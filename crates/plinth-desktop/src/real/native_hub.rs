//! Resolve and publish a single native model set from a pinned Hub tree.

#[cfg(test)]
mod tests;

use std::{io::Read, path::{Path, PathBuf}};

use plinth_core::{
    hash::sha256_bytes,
    manifest::{ManifestFile, Role, Variant, VariantTag, MANIFEST_SCHEMA},
    msg::{Code, Coded},
};
use plinth_engines::{basalt::native_pack, qwen4, EngineId, HardwareFacts, SupportLevel};
use plinth_hub::{probe::{is_commit, ProbeReport}, repo::RepoFile};
use plinth_runtime::{download::DownloadOutcome, library::{native_hub_manifest, MANIFEST_FILE}, Library};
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

pub(super) fn candidate<'a>(report: &'a ProbeReport, file: &'a RepoFile) -> Result<Pack<'a>, Coded> {
    let id = engine(&file.path).expect("native pack from Hub layout");
    let refuse = |detail: String| blocked(&file.path, id, detail);
    if !is_commit(&report.revision) {
        return Err(refuse("Hugging Face did not resolve this revision to a commit.".into()));
    }
    if file.size == 0 || !file.sha256.as_deref().is_some_and(plinth_core::hash::is_valid_sha256) {
        return Err(refuse("Hugging Face did not publish a size and SHA-256 for this pack.".into()));
    }
    let mut files = vec![file];
    if id == EngineId::Basalt {
        if !native_pack::matches_model(file.name(), file.size, file.sha256.as_deref()) {
            return Err(refuse(format!("This pack has SHA-256 {}. The current Basalt adapter accepts {} ({} bytes, SHA-256 {}).", file.sha256.as_deref().unwrap_or_default(), native_pack::FILE, native_pack::SIZE_BYTES, native_pack::SHA256)));
        }
    } else {
        let name = file.name().to_ascii_lowercase();
        if name.split(['-', '_', '.']).any(|p| matches!(p, "vision" | "mmproj" | "mtp" | "draft" | "dflash" | "dflash2")) {
            return Err(refuse("This Strata file is a vision or drafting companion.".into()));
        }
        for name in std::iter::once(qwen4::NATIVE_PLE.file_name()).chain(qwen4::NATIVE_TOKENIZER.iter().map(|p| p.name)) {
            let path = if file.dir().is_empty() { name.to_string() } else { format!("{}/{name}", file.dir()) };
            let companion = report.repo_files.iter().find(|f| f.path == path && f.size > 0)
                .ok_or_else(|| refuse(format!("Strata requires {path} beside the pack.")))?;
            files.push(companion);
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

pub(super) fn verdict(file: &RepoFile, result: &Result<Pack<'_>, Coded>) -> Value {
    let id = engine(&file.path).expect("native pack from Hub layout");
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
    let suffix = sha256_bytes(file.as_bytes());
    let dir = root.join("models").join(owner).join(name).join(format!("{revision}-{}", &suffix[..16]));
    let variant = native_hub_manifest(&dir)?;
    variant.files.iter().any(|f| f.role == Role::Weights && f.path == file).then(|| dir.join(file))
}

pub(super) fn publish(app: &App, lib: &Library, stage: &Path, repo: &str, revision: &str, file: &str, outcomes: Vec<DownloadOutcome>, facts: &HardwareFacts, ctl: &TaskCtl) -> Result<PathBuf, UiErr> {
    use plinth_core::cas::{CopyPolicy, ImportOptions};
    use plinth_runtime::{digests, Error};
    let id = engine(file).expect("native plan");
    let fail = |detail: String| UiErr::of(blocked(file, id, detail));
    let path = stage.join(file);
    let model = qeng::model_files(&path)?;
    if id == EngineId::Strata {
        let mut magic = [0; 8];
        if std::fs::File::open(&path).and_then(|mut f| f.read_exact(&mut magic)).is_err() || !valid_strata_header(&magic) {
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
    let variant = Variant {
        schema: MANIFEST_SCHEMA, id: format!("{repo}@{revision}:{file}"), family: model.facts.architecture.unwrap_or_else(|| "unknown".into()),
        variant: VariantTag::Custom, name: file.into(), engines: vec![id.as_str().into()],
        files: outcomes.iter().map(|o| {
            let path = o.materialized.strip_prefix(stage).expect("downloaded into stage").to_string_lossy().replace('\\', "/");
            let role = if path == file { Role::Weights } else if path.ends_with(".gguf") { Role::Ple } else { Role::Tokenizer };
            ManifestFile { path, role, size: o.size, sha256: o.sha256.clone(), shared: role != Role::Weights }
        }).collect(),
    };
    let io = |p: &Path, source| errors::from_runtime(&Error::Io { path: p.to_path_buf(), source });
    let save = |e| errors::from_runtime(&Error::Core(e));
    variant.save(&stage.join(MANIFEST_FILE)).map_err(save)?;
    if ctl.cancelled.load(std::sync::atomic::Ordering::SeqCst) { return Err(errors::from_runtime(&Error::Cancelled)); }
    let parent = dest.parent().expect("model has a library parent");
    std::fs::create_dir_all(parent).map_err(|e| io(parent, e))?;
    let _g = lib.lock_store();
    if native_hub_manifest(&dest).is_some_and(|v| v == variant) { return Ok(dest.join(file)); }
    let mut cas = lib.open_cas().map_err(|e| errors::from_runtime(&e))?;
    let mut stamps = Vec::new();
    for f in &variant.files {
        let p = stage.join(&f.path);
        if !cas.has_blob(&f.sha256, f.size) {
            cas.import(&p, &ImportOptions { copy: CopyPolicy::forbid(), expect_sha256: Some(f.sha256.clone()), manifest: None }).map_err(save)?;
        }
        stamps.push(digests::stat(&p));
    }
    variant.register(&mut cas).map_err(save)?;
    if let Err(e) = std::fs::rename(stage, &dest) {
        if native_hub_manifest(&dest).is_some_and(|v| v == variant) { return Ok(dest.join(file)); }
        let _ = cas.remove_manifest(&variant.id);
        return Err(io(&dest, e));
    }
    for (f, stamp) in variant.files.iter().zip(stamps) {
        if let Some(stamp) = stamp {
            let _ = digests::record_at(lib.root(), &dest.join(&f.path), &f.sha256, digests::Origin::Download, stamp);
        }
    }
    Ok(dest.join(file))
}
