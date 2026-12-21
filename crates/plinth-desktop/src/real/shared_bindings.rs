//! Explicit shared-companion bindings from the desktop import preview.
//!
//! The preview names files by their scan candidate id and the file's relative path inside
//! that candidate. After the confirmed import the same pair is resolved against the current
//! library listing: the exact `local/<candidate>/imported/<file>` row must exist with the
//! role the person picked. No absolute path from the page is accepted, no file is guessed by
//! name, copied, moved or deleted, and existing per-model choices stay untouched through the
//! engine's explicit binding API (`KeptExisting` is reported, never overwritten).

use super::{errors, library};
use plinth_core::msg::Code;
use plinth_engines::modelmeta::shared_binding::{
    bind_shared_batch, BindingReport, BindingState, SharedBindingJob, SharedCompanionRole,
};
use plinth_engines::modelmeta::ModelStore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// One file named by the import preview: candidate id plus its relative path inside that candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedFileRef {
    pub candidate: String,
    pub file: String,
}

/// One explicit shared-companion request from the import preview's confirmed import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedBindingRequest {
    /// `draft` (MTP), `vision` (mmproj) or `ple`.
    pub role: String,
    pub companion: SharedFileRef,
    #[serde(default)]
    pub models: Vec<SharedFileRef>,
    #[serde(default)]
    pub profile: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Draft,
    Vision,
    Ple,
}

impl Role {
    fn engine_role(self) -> SharedCompanionRole {
        match self {
            Self::Draft => SharedCompanionRole::Draft,
            Self::Vision => SharedCompanionRole::Vision,
            Self::Ple => SharedCompanionRole::Ple,
        }
    }

    fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "draft" | "mtp" => Ok(Self::Draft),
            "vision" | "mmproj" => Ok(Self::Vision),
            "ple" => Ok(Self::Ple),
            other => Err(invalid(format!(
                "unknown shared companion role {other:?}; choose draft, vision or ple"
            ))),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Vision => "vision",
            Self::Ple => "ple",
        }
    }

    fn companion_kind(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Vision => "mmproj",
            Self::Ple => "ple",
        }
    }
}

fn invalid(detail: impl Into<String>) -> String {
    errors::err(Code::InvalidRequest, &[("detail", json!(detail.into()))])
}

fn import_model_dir(root: &Path, id: &str) -> Result<std::path::PathBuf, String> {
    let repo = id.strip_prefix("local/").ok_or_else(|| invalid("invalid import id"))?;
    plinth_runtime::Library::model_dir_at(root, "local", repo, "imported")
        .map_err(|e| errors::from_runtime(&e).plain())
}

pub(super) fn check_import_recovery(lib: &plinth_runtime::Library, id: &str) -> Result<(), String> {
    check_import_recovery_at(lib.root(), id)
}

/// Check the pending marker without opening or creating the library root.
pub(super) fn check_import_recovery_at(root: &Path, id: &str) -> Result<(), String> {
    let dir = import_model_dir(root, id)?;
    plinth_engines::modelmeta::shared_binding::check_pending_bindings(&dir).map_err(invalid)
}

/// Reuse the runtime's destructive-replacement recovery criterion before any
/// desktop side effect (including opening the library root), while the runtime
/// keeps its final check before deleting or replacing model files.
pub(super) fn check_import_replacement_recovery_at(root: &Path, id: &str) -> Result<(), String> {
    let dir = import_model_dir(root, id)?;
    plinth_runtime::library::binding_recovery::refuse_delete(&dir)
        .map_err(|e| errors::from_runtime(&e).plain())
}

fn shared_binding_error(e: plinth_engines::manage::ManageError) -> String {
    let coded = e.coded();
    match coded.code {
        Code::SettingsNotSaved | Code::InvalidModelSettings => errors::coded_string(&coded),
        _ => invalid(e.message),
    }
}

fn has_control(value: &str) -> bool {
    value.chars().any(char::is_control)
}

fn bad_shared_rel_file(file: &str) -> bool {
    file.is_empty()
        || file.chars().count() > 1024
        || has_control(file)
        || file.contains('\\')
        || file.contains(':')
        || file.contains("..")
        || file.starts_with('/')
        || file.split('/').any(|part| part.is_empty() || part == "." || part == "..")
        || !file.to_ascii_lowercase().ends_with(".gguf")
}

/// The single Rust rule for whether a preview file may be chosen as a shared companion or
/// binding target: safe relative `.gguf` and not a later split shard, including downloader-renamed
/// later shards understood by `parse_shard_name`. Preview reports this as `bindable`, the UI filters
/// on it, and [`check_rel_file`] uses the same predicate for confirmation.
pub(super) fn is_shared_bindable_file(file: &str) -> bool {
    !plinth_core::shard::parse_shard_name(file).is_some_and(|part| part.index > 1)
        && !bad_shared_rel_file(file)
}

/// A safe relative `.gguf` path inside a library row. The backend never turns this string into
/// an arbitrary filesystem path: it is only looked up as an exact `(candidate, file)` key in the
/// listing returned by the library root.
fn check_rel_file(label: &str, file: &str) -> Result<(), String> {
    if plinth_core::shard::parse_shard_name(file).is_some_and(|part| part.index > 1) {
        return Err(invalid(format!("{label} {file:?} is a later shard; choose the first GGUF part")));
    }
    if !is_shared_bindable_file(file) {
        Err(invalid(format!(
            "{label} {:?} must be a relative .gguf file inside its import candidate",
            file
        )))
    } else {
        Ok(())
    }
}

fn validate_profile(profile: Option<&str>) -> Result<String, String> {
    let Some(name) = profile else {
        return Err(invalid(
            "a non-empty profile name is required to share an MTP/draft model",
        ));
    };
    let count = name.chars().count();
    if name.trim().is_empty()
        || name.trim() != name
        || count > 96
        || has_control(name)
    {
        return Err(invalid(
            "the shared MTP profile name must be 1 to 96 characters without spaces at the ends or control characters",
        ));
    }
    Ok(name.to_string())
}

struct ListedFile {
    id: String,
    kind: String,
}

fn listing(root: &Path) -> HashMap<(String, String), ListedFile> {
    let mut out = HashMap::new();
    for row in library::list(root) {
        let Some(repo) = row["repo"].as_str() else { continue };
        if !repo.starts_with("local/") || row["source"].as_str() != Some("import") {
            continue;
        }
        let Some(files) = row["files"].as_array() else { continue };
        for f in files {
            let (Some(name), Some(id), Some(kind)) = (
                f["name"].as_str(),
                f["id"].as_str(),
                f["kind"].as_str(),
            ) else {
                continue;
            };
            // The only id shape an import preview can name; a mismatching listing entry is ignored.
            if id != format!("{repo}/imported/{name}") {
                continue;
            }
            out.insert(
                (repo.to_string(), name.to_string()),
                ListedFile {
                    id: id.to_string(),
                    kind: kind.to_string(),
                },
            );
        }
    }
    out
}

fn preview_candidate_dir(src: &Path, candidate: &plinth_runtime::ImportCandidate) -> std::path::PathBuf {
    if candidate.rel.is_empty() {
        src.to_path_buf()
    } else {
        src.join(candidate.rel.replace('/', std::path::MAIN_SEPARATOR_STR))
    }
}

/// Validate the preview-shaped refs against the scan that produced them, before anything is
/// imported or written. The library listing is checked again after the confirmed import.
pub(super) fn precheck_preview(
    src: &Path,
    selected: &[plinth_runtime::ImportCandidate],
    requests: &[SharedBindingRequest],
) -> Result<(), String> {
    if requests.is_empty() {
        return Ok(());
    }
    // Resolve the same canonical source the runtime scan uses (junctions, links, short names)
    // so preview/preflight never identify a candidate by the entered alias spelling.
    let canonical_src = plinth_runtime::library::canonical_import_source(src)
        .map_err(|e| errors::from_runtime(&e).plain())?;
    let src = canonical_src.as_path();
    let by_id: HashMap<&str, &plinth_runtime::ImportCandidate> = selected
        .iter()
        .map(|c| (c.id.as_str(), c))
        .collect();
    if requests.len() > 32 {
        return Err(invalid("too many shared companion requests in one import"));
    }
    for req in requests {
        let role = Role::parse(&req.role)?;
        let _profile = if role == Role::Draft {
            Some(validate_profile(req.profile.as_deref())?)
        } else {
            None
        };
        if req.models.is_empty() {
            return Err(invalid(
                "choose at least one model version to share the companion with",
            ));
        }
        if !req.companion.candidate.starts_with("local/") {
            return Err(invalid(format!(
                "companion candidate {:?} is not a local import candidate",
                req.companion.candidate
            )));
        }
        check_rel_file("shared companion", &req.companion.file)?;
        let c = by_id.get(req.companion.candidate.as_str()).ok_or_else(|| {
            invalid(format!(
                "companion candidate {:?} is not selected for this import",
                req.companion.candidate
            ))
        })?;
        if !c.files.iter().any(|f| f == &req.companion.file) {
            return Err(invalid(format!(
                "shared companion {:?} is not a file of candidate {:?}",
                req.companion.file, req.companion.candidate
            )));
        }
        let abs = preview_candidate_dir(src, c).join(req.companion.file.replace('/', std::path::MAIN_SEPARATOR_STR));
        let kind = library::import_file_kind(&abs);
        if kind != role.companion_kind() {
            return Err(invalid(format!(
                "{:?} is listed as {kind}, not as the chosen {} companion",
                req.companion.file,
                role.as_str()
            )));
        }
        let mut targets = BTreeSet::new();
        for model in &req.models {
            if !model.candidate.starts_with("local/") {
                return Err(invalid(format!(
                    "target candidate {:?} is not a local import candidate",
                    model.candidate
                )));
            }
            check_rel_file("shared binding target", &model.file)?;
            let mc = by_id.get(model.candidate.as_str()).ok_or_else(|| {
                invalid(format!(
                    "target candidate {:?} is not selected for this import",
                    model.candidate
                ))
            })?;
            if !mc.files.iter().any(|f| f == &model.file) {
                return Err(invalid(format!(
                    "shared binding target {:?} is not a file of candidate {:?}",
                    model.file, model.candidate
                )));
            }
            let abs = preview_candidate_dir(src, mc).join(model.file.replace('/', std::path::MAIN_SEPARATOR_STR));
            let kind = library::import_file_kind(&abs);
            if kind != "model" {
                return Err(invalid(format!(
                    "shared binding target {:?} is listed as {kind}, not as a model file",
                    model.file
                )));
            }
            let key = (model.candidate.clone(), model.file.clone());
            if key == (req.companion.candidate.clone(), req.companion.file.clone()) {
                return Err(invalid(
                    "the shared companion itself cannot also be a target model version",
                ));
            }
            targets.insert(key);
        }
        if targets.is_empty() {
            return Err(invalid(
                "choose at least one distinct model version to share the companion with",
            ));
        }
    }
    Ok(())
}

struct ResolvedRef {
    reference: SharedFileRef,
    id: String,
}

struct ResolvedRequest {
    role: Role,
    companion: ResolvedRef,
    models: Vec<ResolvedRef>,
    profile: Option<String>,
}

fn resolve_ref(
    listed: &HashMap<(String, String), ListedFile>,
    reference: &SharedFileRef,
    expected_kind: &str,
    role_label: &str,
) -> Result<ResolvedRef, String> {
    if !reference.candidate.starts_with("local/") {
        return Err(invalid(format!(
            "{role_label} candidate {:?} is not a local import candidate",
            reference.candidate
        )));
    }
    check_rel_file(role_label, &reference.file)?;
    let got = listed
        .get(&(reference.candidate.clone(), reference.file.clone()))
        .ok_or_else(|| {
            invalid(format!(
                "{role_label} {}/{} is not an exact file in the model library after import; no shared binding was written",
                reference.candidate, reference.file
            ))
        })?;
    if got.kind != expected_kind {
        return Err(invalid(format!(
            "{role_label} {:?} is listed as {}, not as {expected_kind}; no shared binding was written",
            reference.file, got.kind
        )));
    }
    Ok(ResolvedRef {
        reference: reference.clone(),
        id: got.id.clone(),
    })
}

/// Resolve and apply all shared binding requests for a confirmed import. Structural checks run
/// for every request before anything is locked or written; every role and model then goes through
/// one merged engine transaction (precheck, prelock all real target folders, merged write, safe
/// rollback), so a failure cannot leave an earlier role silently written.
pub(super) fn apply_shared_bindings(
    root: &Path,
    requests: &[SharedBindingRequest],
) -> Result<Value, String> {
    if requests.is_empty() {
        return Ok(json!([]));
    }
    if requests.len() > 32 {
        return Err(invalid("too many shared companion requests in one import"));
    }
    let listed = listing(root);
    let mut resolved: Vec<ResolvedRequest> = Vec::with_capacity(requests.len());
    for req in requests {
        let role = Role::parse(&req.role)?;
        let profile = if role == Role::Draft {
            Some(validate_profile(req.profile.as_deref())?)
        } else {
            None
        };
        if req.models.is_empty() {
            return Err(invalid(
                "choose at least one model version to share the companion with",
            ));
        }
        let companion = resolve_ref(
            &listed,
            &req.companion,
            role.companion_kind(),
            "shared companion",
        )?;
        let mut seen = BTreeSet::new();
        let mut models = Vec::new();
        for model in &req.models {
            let resolved = resolve_ref(&listed, model, "model", "shared binding target")?;
            let key = (model.candidate.clone(), model.file.clone());
            if key == (req.companion.candidate.clone(), req.companion.file.clone()) {
                return Err(invalid(
                    "the shared companion itself cannot also be a target model version",
                ));
            }
            if seen.insert(resolved.id.clone()) {
                models.push(resolved);
            }
        }
        if models.is_empty() {
            return Err(invalid(
                "choose at least one distinct model version to share the companion with",
            ));
        }
        resolved.push(ResolvedRequest {
            role,
            companion,
            models,
            profile,
        });
    }

    let lib = plinth_engines::Library::new(root);
    let store = ModelStore::new(&lib);
    let jobs: Vec<SharedBindingJob> = resolved
        .iter()
        .map(|plan| {
            let model_ids: Vec<String> = plan.models.iter().map(|m| m.id.clone()).collect();
            let mut ple_model_paths = BTreeMap::new();
            if plan.role == Role::Ple {
                for id in &model_ids {
                    if let Some(path) = library::resolved_ple_model_path(root, id) {
                        ple_model_paths.insert(id.clone(), path);
                    }
                }
            }
            SharedBindingJob {
                role: plan.role.engine_role(),
                companion: plan.companion.id.clone(),
                models: model_ids,
                draft_profile: plan.profile.clone(),
                ple_model_paths,
            }
        })
        .collect();
    let reports = bind_shared_batch(&store, &jobs).map_err(|mut e| {
        enrich_shared_failure(&mut e, &resolved);
        shared_binding_error(e)
    })?;
    if reports.len() != resolved.len() {
        return Err(invalid(
            "shared companion binding returned an unexpected report count",
        ));
    }
    let out: Vec<Value> = resolved
        .into_iter()
        .zip(reports)
        .map(|(plan, report)| report_json(plan, report))
        .collect();
    Ok(json!(out))
}

/// Add the preview's candidate/file labels to the engine's model-id failure report, so the UI can
/// name the exact selected files of every applied/unapplied item without guessing from paths.
fn enrich_shared_failure(e: &mut plinth_engines::manage::ManageError, resolved: &[ResolvedRequest]) {
    let mut model_refs: HashMap<&str, (&str, &str)> = HashMap::new();
    let mut companion_refs: HashMap<&str, (&str, &str)> = HashMap::new();
    for plan in resolved {
        companion_refs.insert(
            plan.companion.id.as_str(),
            (
                plan.companion.reference.candidate.as_str(),
                plan.companion.reference.file.as_str(),
            ),
        );
        for model in &plan.models {
            model_refs.insert(
                model.id.as_str(),
                (
                    model.reference.candidate.as_str(),
                    model.reference.file.as_str(),
                ),
            );
        }
    }
    let Some(shared) = e.params.get_mut("shared_binding") else {
        return;
    };
    for list_key in ["applied", "unapplied"] {
        let Some(items) = shared[list_key].as_array_mut() else {
            continue;
        };
        for item in items {
            if let Some(model_id) = item["model"].as_str() {
                if let Some((candidate, file)) = model_refs.get(model_id) {
                    item["candidate"] = json!(candidate);
                    item["file"] = json!(file);
                }
            }
            if let Some(companion_id) = item["companion"].as_str() {
                if let Some((candidate, file)) = companion_refs.get(companion_id) {
                    item["companion_candidate"] = json!(candidate);
                    item["companion_file"] = json!(file);
                }
            }
        }
    }
}

fn report_json(plan: ResolvedRequest, report: BindingReport) -> Value {
    let by_id: HashMap<&str, &ResolvedRef> = plan
        .models
        .iter()
        .map(|m| (m.id.as_str(), m))
        .collect();
    let models: Vec<Value> = report
        .models
        .iter()
        .map(|binding| {
            let resolved = by_id.get(binding.model.as_str());
            let (state, detail) = match &binding.state {
                BindingState::Bound => ("bound", None),
                BindingState::AlreadyBound => ("already_bound", None),
                BindingState::KeptExisting(detail) => ("kept_existing", Some(detail.clone())),
                BindingState::Refused(detail) => ("refused", Some(detail.clone())),
            };
            json!({
                "candidate": resolved.map(|r| r.reference.candidate.clone()),
                "file": resolved.map(|r| r.reference.file.clone()),
                "id": binding.model,
                "state": state,
                "detail": detail,
            })
        })
        .collect();
    json!({
        "role": plan.role.as_str(),
        "companion": {
            "candidate": plan.companion.reference.candidate,
            "file": plan.companion.reference.file,
            "id": plan.companion.id,
        },
        "profile": plan.profile,
        "models": models,
        "recovery_files": report.recovery_files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "bound": report.bound(),
        "already_bound": report.already_bound(),
        "kept_existing": report.kept_existing(),
        "refused": report.refused(),
    })
}

#[cfg(test)]
mod tests;
