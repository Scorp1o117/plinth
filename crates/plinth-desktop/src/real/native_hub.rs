//! Resolve and publish a single native model set from a pinned Hub tree.

#[cfg(test)]
mod tests;

use std::{
    fs, io::{self, Read}, path::{Path, PathBuf}, sync::atomic::Ordering,
};

use plinth_core::{
    cas::{Cas, CopyPolicy, ImportOptions, Placement},
    hash::sha256_bytes,
    manifest::{ManifestFile, Role, Variant, VariantTag, MANIFEST_SCHEMA},
    msg::{Code, Coded},
};
use plinth_engines::{ninfer, qwen4, EngineId, HardwareFacts, SupportLevel};
use plinth_hub::{probe::{is_commit, ProbeReport}, repo::RepoFile};
use plinth_runtime::{digests, download::DownloadOutcome, library::{native_hub_manifest, MANIFEST_FILE}, Error, Library};
use serde_json::{json, Value};

use super::{errors::{self, UiErr}, qeng, state::{gb, App, TaskCtl}};

pub(super) struct Pack<'a> {
    pub engine: EngineId,
    // Weights first, followed by required companions, all relative to the Hub tree.
    pub files: Vec<&'a RepoFile>,
}

pub(super) fn engine(path: &str) -> Option<EngineId> {
    EngineId::for_native_pack(Path::new(path))
}

fn blocked(file: &str, engine: EngineId, detail: impl Into<String>) -> Coded {
    Coded::new(Code::HubPackUnavailable).with("file", file).with("engine", engine.label()).with("detail", detail.into())
}

/// A tree entry in the native-pack list whose path names no engine: skipped by the card, never a panic.
fn not_a_pack(file: &str) -> Coded {
    Coded::new(Code::HubPackUnavailable).with("file", file).with("detail", "This file is not a native pack.")
}

pub(super) fn wrong_engine(file: &str, engine: EngineId) -> UiErr {
    UiErr::of(blocked(file, engine, "Choose the engine that reads this pack."))
}

fn valid_strata_header(bytes: &[u8]) -> bool {
    // The magic from Strata's v1 reader (engine/include/strata/artifact/strata_layout.hpp).
    bytes.starts_with(b"STRATA\0\x01")
}

pub(super) async fn inspect_strata(app: &App, repo: &str, revision: &str, file: &str) -> Result<(), String> {
    let bytes = app.hub_client()?.read_range(repo, revision, file, 0, 8).await.map_err(|e| errors::from_hub(&e))?;
    if !valid_strata_header(&bytes.bytes) {
        return Err(errors::coded_string(&blocked(file, EngineId::Strata, "The file has no Strata v1 pack header.")));
    }
    Ok(())
}

pub(super) async fn inspect_ninfer<'a>(
    app: &App,
    repo: &str,
    revision: &str,
    file: &str,
    repo_files: &'a [RepoFile],
) -> Result<Vec<RepoFile>, String> {
    let refuse = |detail: String| errors::coded_string(&blocked(file, EngineId::Ninfer, detail));
    let client = app.hub_client()?;
    let entry = repo_files.iter().find(|f| f.path == file)
        .ok_or_else(|| refuse("The NInfer entry is missing from the repository listing.".into()))?;
    let head = client.read_range(repo, revision, file, 0, 32).await.map_err(|e| errors::from_hub(&e))?;
    if head.bytes.len() < 32 || &head.bytes[..8] != b"NINFER\0\x03" {
        let detail = if head.bytes.starts_with(b"NINFER\0") { "This NInfer artifact is not the supported v3 format." } else { "The file has no NInfer v3 pack header." };
        return Err(refuse(detail.into()));
    }
    let json_len = u64::from_le_bytes(head.bytes[8..16].try_into().expect("8-byte slice"));
    let minimum = 32u64.checked_add(1).unwrap_or(u64::MAX);
    if json_len == 0 || json_len > 64 << 20 || json_len > entry.size.saturating_sub(minimum) {
        return Err(refuse("The NInfer pack has an invalid or truncated directory length.".into()));
    }
    let dir = client.read_range(repo, revision, file, 32, json_len).await.map_err(|e| errors::from_hub(&e))?;
    if dir.bytes.len() as u64 != json_len {
        return Err(refuse("The NInfer directory JSON is truncated.".into()));
    }
    let json: Value = serde_json::from_slice(&dir.bytes).map_err(|_| refuse("The NInfer pack directory JSON could not be read.".into()))?;
    let layout = ninfer::validate_directory_json(&json).map_err(|e| refuse(format!("The NInfer pack directory is invalid: {e}")))?;
    let expected_entry = ninfer::expected_entry_file_bytes(json_len, layout.entry_payload_bytes)
        .ok_or_else(|| refuse("The NInfer entry length overflows.".into()))?;
    if entry.size != expected_entry {
        let detail = if entry.size < expected_entry {
            format!("The NInfer entry is truncated: the directory requires {expected_entry} bytes, the repository lists {} bytes.", entry.size)
        } else {
            format!("The NInfer entry length differs from the directory (expected {expected_entry} bytes, found {} bytes).", entry.size)
        };
        return Err(refuse(detail));
    }
    if entry.sha256.as_deref().is_none_or(|s| !plinth_core::hash::is_valid_sha256(s)) {
        return Err(refuse("Hugging Face did not publish a SHA-256 for the NInfer entry.".into()));
    }
    let prefix = match file.rsplit_once('/') { Some((d, _)) => format!("{d}/"), None => String::new() };
    let mut selected = vec![entry.clone()];
    let mut names = std::collections::BTreeSet::new();
    for (offset, (name, payload)) in layout.continuations.iter().enumerate() {
        if !names.insert(name.as_str()) {
            return Err(refuse("The NInfer pack directory names a duplicate continuation file.".into()));
        }
        let path = format!("{prefix}{name}");
        let part = repo_files.iter().find(|f| f.path == path)
            .ok_or_else(|| refuse(format!("The NInfer pack directory names {path}, but the repository listing does not contain it.")))?;
        let expected = ninfer::expected_continuation_file_bytes(*payload)
            .ok_or_else(|| refuse("The NInfer continuation length overflows.".into()))?;
        if part.size != expected {
            let detail = if part.size < expected {
                format!("The NInfer continuation {path} is truncated: the directory requires {expected} bytes, the repository lists {} bytes.", part.size)
            } else {
                format!("The NInfer continuation {path} length differs from the directory (expected {expected} bytes, found {} bytes).", part.size)
            };
            return Err(refuse(detail));
        }
        if part.sha256.as_deref().is_none_or(|s| !plinth_core::hash::is_valid_sha256(s)) {
            return Err(refuse(format!("Hugging Face did not publish a SHA-256 for {path}.")));
        }
        let part_head = client.read_range(repo, revision, &part.path, 0, 32).await.map_err(|e| errors::from_hub(&e))?;
        let declared_index = (offset + 1) as u64;
        if part_head.bytes.len() < 32
            || &part_head.bytes[..8] != b"NINPRT\0\x03"
            || u64::from_le_bytes(part_head.bytes[8..16].try_into().expect("8-byte slice")) != declared_index
            || part_head.bytes[16..32] != head.bytes[16..32]
        {
            return Err(refuse(format!("The NInfer continuation {path} header does not belong to this entry.")));
        }
        selected.push(part.clone());
    }
    Ok(selected)
}

/// Continuation parts of a `.ninfer` entry: sibling files named `<entry>.part-<digits>`, in part order.
fn ninfer_parts<'a>(files: &'a [RepoFile], file: &'a RepoFile) -> Vec<&'a RepoFile> {
    let prefix = format!("{}.part-", file.path.to_ascii_lowercase());
    let mut parts: Vec<&RepoFile> = files
        .iter()
        .filter(|f| {
            f.path.to_ascii_lowercase().strip_prefix(&prefix)
                .is_some_and(|suffix| !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()))
        })
        .collect();
    parts.sort_by(|a, b| a.path.cmp(&b.path));
    parts
}

pub(super) fn candidate<'a>(report: &'a ProbeReport, file: &'a RepoFile) -> Result<Pack<'a>, Coded> {
    let id = engine(&file.path).ok_or_else(|| not_a_pack(&file.path))?;
    let refuse = |detail: String| blocked(&file.path, id, detail);
    if !is_commit(&report.revision) {
        return Err(refuse("Hugging Face did not resolve this revision to a commit.".into()));
    }
    if file.size == 0 || !file.sha256.as_deref().is_some_and(plinth_core::hash::is_valid_sha256) {
        return Err(refuse("Hugging Face did not publish a size and SHA-256 for this pack.".into()));
    }
    let mut files = vec![file];
    if id == EngineId::Ninfer {
        // A .ninfer entry names its continuation parts as sibling files (`<entry>.part-0001` ...).
        if !file.name().to_ascii_lowercase().ends_with(".ninfer") {
            return Err(refuse(format!("{} is not a .ninfer pack.", file.path)));
        }
        if plinth_core::native::is_ninfer_override_table(file.name()) {
            return Err(refuse(format!("{} is an optional NInfer table override, not a standalone model. Choose the base .ninfer pack instead.", file.path)));
        }
        for part in ninfer_parts(&report.repo_files, file) {
            if part.size == 0 || !part.sha256.as_deref().is_some_and(plinth_core::hash::is_valid_sha256) {
                return Err(refuse(format!("Hugging Face did not publish a size and SHA-256 for {}.", part.path)));
            }
            files.push(part);
        }
    } else if id == EngineId::Basalt {
        // Any `.basalt` pack is Basalt's file: Plinth does not decide whether its bytes are the published ones, and a pack it
        // did not publish is imported as it is and shown as unverified (the engine decides at load). Only the Hub's own
        // metadata is required — a resolved commit, a size and a SHA-256 — so the download's integrity check has something
        // to check the bytes against.
        if !file.name().to_ascii_lowercase().ends_with(".basalt") {
            return Err(refuse(format!("{} is not a .basalt pack.", file.path)));
        }
    } else {
        // One reading of a pack's name for every selection (issues #75 and #94): the picture file and the MTP draft layer
        // are companions, and the message names the main pack of the same tree to pick instead.
        let role = plinth_core::native::pack_role(&file.path);
        if role.is_sidecar() {
            let dir = file.dir();
            let main = report.repo_files.iter().find(|f| {
                f.dir() == dir && plinth_core::native::is_pack(&f.path) && plinth_core::native::pack_role(&f.path) == plinth_core::native::PackRole::Main
            });
            let kind = plinth_engines::qwen4::sidecar_kind(role);
            return Err(refuse(match main {
                Some(m) => format!("This is the {kind} companion of the pack, not a model. Choose the main pack {} instead.", m.path),
                None => format!("This is the {kind} companion of a pack, not a model. Choose the repository's main .strata pack instead."),
            }));
        }
        let required: Vec<String> = std::iter::once(qwen4::NATIVE_PLE.file_name())
            .chain(qwen4::NATIVE_TOKENIZER.iter().map(|p| p.name))
            .map(|name| if file.dir().is_empty() { name.to_string() } else { format!("{}/{name}", file.dir()) })
            .collect();
        let missing: Vec<String> = required
            .iter()
            .filter(|path| !report.repo_files.iter().any(|f| f.size > 0 && f.path.as_str() == path.as_str()))
            .cloned()
            .collect();
        if missing.is_empty() {
            for path in &required {
                // The tokenizer files are plain (non-LFS) Hub files, so the tree carries no SHA-256 for them, unlike the
                // weights. Accepting the size here is safe because the downloader records the hash of the bytes it
                // received and the manifest pins it: the next launch verifies the local file against that hash. These
                // files are small JSON/templates the engine only reads; nothing here is executed, and a different
                // upstream revision is not silently mixed in because the pack itself is pinned to a commit.
                let companion = report
                    .repo_files
                    .iter()
                    .find(|f| f.size > 0 && f.path.as_str() == path.as_str())
                    .expect("all required companions were checked above");
                files.push(companion);
            }
        } else if let Some(shape) = plinth_core::native::non_qwen4_pack_shape_hint(&format!("{}/{}", report.repo, file.path)) {
            return Err(refuse(format!(
                "Qwen4 companion {} is missing beside {}. The path or name also contains {}, which may indicate a {} Strata native pack; if it is one, this build does not support that shape, and the Qwen4 PLE table and tokenizer files do not apply to it. Nothing was downloaded.",
                missing.join(", "),
                file.path,
                shape.label(),
                shape.label()
            )));
        } else {
            return Err(refuse(format!("Strata requires {} beside the pack.", missing[0])));
        }
    }
    Ok(Pack { engine: id, files })
}

pub(super) fn support(app: &App, root: &Path, facts: &HardwareFacts, file: &str, id: EngineId) -> Result<(), Coded> {
    let supported = qeng::make(app, root, id).map_err(|e| blocked(file, id, e.english()))?.probe_support(facts);
    if supported.level == SupportLevel::Unsupported {
        return Err(blocked(file, id, supported.reasons.join(" ")));
    }
    Ok(())
}

pub(super) fn verdict(id: EngineId, file: &RepoFile, result: &Result<Pack<'_>, Coded>) -> Value {
    let reason = match result {
        Ok(_) => Coded::new(Code::HubPackUnverified).with("engine", id.label()),
        Err(why) => why.clone(),
    };
    let bytes = result.as_ref().map_or(file.size, |p| p.files.iter().map(|f| f.size).sum());
    json!({ "level": if result.is_ok() { "slow" } else { "unsupported" }, "reason": reason,
        "level_label": result.is_ok().then_some("unverified"),
        "engine": id.as_str(), "disk_gb": gb(bytes), "verified": false, "estimate": false })
}

fn model_dir(lib: &Library, repo: &str, revision: &str, file: &str) -> plinth_runtime::Result<PathBuf> {
    let (owner, name) = repo.split_once('/').unwrap_or_default();
    let suffix = sha256_bytes(file.as_bytes());
    lib.model_dir(owner, name, &format!("{revision}-{}", &suffix[..16]))
}

pub(super) fn ready_path(root: &Path, repo: &str, revision: &str, file: &str) -> Option<PathBuf> {
    if !is_commit(revision) { return None; }
    let (owner, name) = repo.split_once('/')?;
    if [owner, name].iter().any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains(['/', '\\', ':'])) { return None; }
    // The file is a path inside the pack's own folder and nothing else: a separator Windows takes, a drive or a `..`
    // would lead the answer out of the folder the manifest describes.
    if file.is_empty() || file.contains(['\\', ':']) || !Path::new(file).components().all(|c| matches!(c, std::path::Component::Normal(_))) { return None; }
    let suffix = sha256_bytes(file.as_bytes());
    let dir = root.join("models").join(owner).join(name).join(format!("{revision}-{}", &suffix[..16]));
    let variant = native_hub_manifest(&dir)?;
    variant.files.iter().any(|f| f.role == Role::Weights && f.path == file).then(|| dir.join(file))
}

pub(super) fn publish(app: &App, lib: &Library, stage: &Path, repo: &str, revision: &str, file: &str, outcomes: Vec<DownloadOutcome>, facts: &HardwareFacts, ctl: &TaskCtl) -> Result<PathBuf, UiErr> {
    let id = engine(file).expect("native plan");
    let fail = |detail: String| UiErr::of(blocked(file, id, detail));
    let path = stage.join(file);
    let model = qeng::model_files(&path)?;
    if id == EngineId::Ninfer {
        let inspected: std::collections::BTreeSet<String> = model.shards.iter()
            .map(|p| p.strip_prefix(stage).map_err(|_| fail("The inspected NInfer pack is outside the test folder.".into()))
                .map(|p| p.to_string_lossy().replace('\\', "/")))
            .collect::<Result<_, _>>()?;
        let downloaded: std::collections::BTreeSet<String> = outcomes.iter()
            .map(|o| o.materialized.strip_prefix(stage).map_err(|_| fail("A downloaded NInfer file is outside the test folder.".into()))
                .map(|p| p.to_string_lossy().replace('\\', "/")))
            .collect::<Result<_, _>>()?;
        if inspected != downloaded {
            return Err(fail("The downloaded NInfer files do not match the pack directory inspected before the download.".into()));
        }
    }
    if id == EngineId::Strata {
        let mut magic = [0; 8];
        if fs::File::open(&path).and_then(|mut f| f.read_exact(&mut magic)).is_err() || !valid_strata_header(&magic) {
            return Err(fail("The file has no Strata v1 pack header.".into()));
        }
        if !model.facts.has_per_layer_token_embd {
            return Err(fail(format!("{} has no {} tensor.", qwen4::NATIVE_PLE.file_name(), qwen4::PLE_TENSOR)));
        }
    }
    let adapter = qeng::make(app, lib.root(), id)?;
    let s = adapter.probe_model(&model, facts);
    if s.level == SupportLevel::Unsupported { return Err(fail(s.reasons.join(" "))); }

    let dest = model_dir(lib, repo, revision, file).map_err(|e| errors::from_runtime(&e))?;
    let files = outcomes.iter().map(|o| {
        let path = o.materialized.strip_prefix(stage)
            .map_err(|_| fail(format!("The downloaded file {} is not inside the test folder {}.", o.materialized.display(), stage.display())))?;
        let path = path.to_string_lossy().replace('\\', "/");
        let role = if path == file {
            Role::Weights
        } else if id == EngineId::Ninfer {
            Role::Other
        } else if path.ends_with(".gguf") {
            Role::Ple
        } else {
            Role::Tokenizer
        };
        Ok(ManifestFile { path, role, size: o.size, sha256: o.sha256.clone(), shared: role != Role::Weights })
    }).collect::<Result<Vec<_>, UiErr>>()?;
    let variant = Variant {
        schema: MANIFEST_SCHEMA, id: format!("{repo}@{revision}:{file}"), family: model.facts.architecture.unwrap_or_else(|| "unknown".into()),
        variant: VariantTag::Custom, name: file.into(), engines: vec![id.as_str().into()], files,
    };
    commit_set(lib, stage, &dest, &variant, ctl).map_err(|e| errors::from_runtime(&e))?;
    Ok(dest.join(file))
}

fn commit_set(lib: &Library, stage: &Path, dest: &Path, variant: &Variant, ctl: &TaskCtl) -> plinth_runtime::Result<()> {
    variant.save(&stage.join(MANIFEST_FILE))?;
    check_cancelled(ctl)?;
    let parent = dest.parent().expect("model has a library parent");
    let _g = lib.lock_store();
    check_cancelled(ctl)?;
    let models = lib.models_dir();
    let mut dir = models.clone();
    ensure_directory(&dir)?;
    for part in parent.strip_prefix(&models).expect("model directory under library").components() {
        dir.push(part);
        ensure_directory(&dir)?;
    }

    let repair = match fs::symlink_metadata(dest) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        other => {
            let directory = io_at(dest, other)?;
            let receipt = dest.join(MANIFEST_FILE);
            let owned = directory.is_dir() && !is_link(&directory)
                && fs::symlink_metadata(&receipt).is_ok_and(|m| m.is_file() && !is_link(&m))
                && Variant::load(&receipt).is_ok_and(|old| old == *variant);
            if !owned {
                return Err(Error::InvalidRequest(format!("{} contains a different model or has no matching native manifest", dest.display())));
            }
            true
        }
    };
    let mut cas = lib.open_cas()?;
    let mut stamps = Vec::new();
    for f in &variant.files {
        let p = stage.join(&f.path);
        if !cas.has_blob(&f.sha256, f.size) {
            cas.import(&p, &ImportOptions { copy: CopyPolicy::forbid(), expect_sha256: Some(f.sha256.clone()), manifest: None })?;
        }
        stamps.push(digests::stat(&p));
    }
    // Track the exact delta so a failed rename or repair cannot unregister an earlier set.
    let added: std::collections::BTreeSet<_> = variant.files.iter().map(|f| f.sha256.as_str())
        .filter(|sha| !cas.entry(sha).is_some_and(|e| e.manifests.contains(&variant.id))).collect();
    check_cancelled(ctl)?;
    if !added.is_empty() { cas.add_refs(&variant.id, added.iter().copied())?; }
    let result = check_cancelled(ctl).and_then(|()| {
        if repair { repair_set(&cas, dest, variant, ctl) } else { io_at(dest, fs::rename(stage, dest)) }
    });
    if let Err(e) = result {
        if !added.is_empty() { cas.remove_refs(&variant.id, added)?; }
        return Err(e);
    }
    for (f, stamp) in variant.files.iter().zip(stamps) {
        if let Some(stamp) = stamp {
            let _ = digests::record_at(lib.root(), &dest.join(&f.path), &f.sha256, digests::Origin::Download, stamp);
        }
    }
    Ok(())
}

fn io_at<T>(path: &Path, result: io::Result<T>) -> plinth_runtime::Result<T> {
    result.map_err(|source| Error::Io { path: path.to_path_buf(), source })
}

/// Returns true when this call created the directory.
fn ensure_directory(path: &Path) -> plinth_runtime::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !is_link(&meta) => Ok(false),
        Ok(_) => Err(Error::InvalidRequest(format!("{} is not a regular model directory", path.display()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => io_at(path, fs::create_dir(path)).map(|()| true),
        Err(e) => io_at(path, Err(e)),
    }
}

fn check_cancelled(ctl: &TaskCtl) -> plinth_runtime::Result<()> {
    if ctl.cancelled.load(Ordering::SeqCst) { Err(Error::Cancelled) } else { Ok(()) }
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT, including junctions
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

fn repair_set(cas: &Cas, dest: &Path, variant: &Variant, ctl: &TaskCtl) -> plinth_runtime::Result<()> {
    let mut links = Vec::new();
    let mut dirs = Vec::new();
    let result = (|| {
        for f in &variant.files {
            check_cancelled(ctl)?;
            let path = Path::new(&f.path);
            let mut parent = dest.to_path_buf();
            for part in path.parent().expect("manifest paths are relative").components() {
                parent.push(part);
                if ensure_directory(&parent)? { dirs.push(parent.clone()); }
            }
            let dest_file = dest.join(path);
            match fs::symlink_metadata(&dest_file) {
                Ok(meta) if meta.is_file() && !is_link(&meta) && meta.len() == f.size => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                _ => return Err(Error::InvalidRequest(format!("{} is not a regular model file of the expected size", dest_file.display()))),
            }
            match cas.materialize(&f.sha256, &dest_file, CopyPolicy::forbid()) {
                Ok(linked) if linked.placement == Placement::Hardlinked => links.push(dest_file),
                Ok(_) => {}
                Err(plinth_core::Error::DestinationExists { .. }) if plinth_core::hash::sha256_file(&dest_file)? == (f.sha256.clone(), f.size) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        // Try every rollback step even if Windows holds one of the new entries open.
        let mut rollback_error = None;
        for path in links.iter().rev() {
            if let Err(err) = io_at(path, fs::remove_file(path)) { rollback_error.get_or_insert(err); }
        }
        for path in dirs.iter().rev() {
            if let Err(err) = io_at(path, fs::remove_dir(path)) { rollback_error.get_or_insert(err); }
        }
        return Err(rollback_error.unwrap_or(e));
    }
    Ok(())
}
