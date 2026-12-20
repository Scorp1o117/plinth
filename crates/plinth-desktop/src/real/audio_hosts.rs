//! Library-backed managed audio host selection and read-only readiness status.
//!
//! The frontend sends an audio kind, opaque library candidate ids and optional speech
//! identifiers. It cannot supply a path, command, URL, port or credential.
//! Every candidate is re-resolved under the canonical library root on each request, and the
//! selected pair is launched through the gateway's existing `start_audio_host` ownership and
//! readiness path. Nothing starts with the app or when the page opens.

use super::{
    hw,
    state::{App, Slot},
};
use plinth_engines::{
    audio_sidecar::AudioSidecarEngine,
    contract::{Engine, ModelFormat, ModelRef, Prepared},
    gateway::AudioKind,
    hardware::Devices,
    library::Library,
    runner::LaunchRequest,
    types::{LaunchOptions, Preset, PresetId, Tuning},
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tauri::State;

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

const MAX_CANDIDATES: usize = 64;
const MAX_ID_CHARS: usize = 256;

#[derive(Clone)]
struct EngineCandidate {
    id: String,
    label: String,
    version: String,
    rel_build: PathBuf,
    rel_executable: PathBuf,
}

#[derive(Clone)]
struct ModelCandidate {
    id: String,
    label: String,
    name: String,
    dir: PathBuf,
}

#[derive(Clone, Default)]
struct Candidates {
    engines: Vec<EngineCandidate>,
    transcriptions: Vec<ModelCandidate>,
    speech: Vec<ModelCandidate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AudioBuildRecord {
    engine: String,
    version: String,
    backend: String,
    server_exe: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioHostReq {
    kind: String,
    engine_id: String,
    model_id: String,
    #[serde(default, deserialize_with = "provided")]
    tts_voice: Option<String>,
    #[serde(default, deserialize_with = "provided")]
    tts_sid: Option<i32>,
}

// Only omission selects the default. Reject explicit null or the wrong type.
fn provided<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioHostKindReq {
    kind: String,
}

fn parse_kind(value: &str) -> Result<AudioKind, String> {
    match value {
        "transcriptions" => Ok(AudioKind::Transcriptions),
        "speech" => Ok(AudioKind::Speech),
        _ => Err("Choose the transcription or speech audio route.".into()),
    }
}

fn clean_text(value: &str, max_chars: usize) -> bool {
    !value.is_empty()
        && value.chars().count() <= max_chars
        && !value.chars().any(|c| c.is_control() || c == '\0')
}

fn plain_relative(value: &str) -> Option<PathBuf> {
    if value.is_empty() || value.len() > 160 || value.contains([':', '\\']) || value.starts_with('/') {
        return None;
    }
    let path = Path::new(value);
    let mut parts = 0usize;
    for component in path.components() {
        match component {
            Component::Normal(part) if !part.is_empty() => parts += 1,
            _ => return None,
        }
    }
    (parts > 0).then(|| path.to_path_buf())
}

fn safe_label(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .take(80)
        .collect()
}

fn display_id(root: &Path, path: &Path) -> Option<(PathBuf, String)> {
    let root = root.canonicalize().ok()?;
    let canon = path.canonicalize().ok()?;
    if !canon.starts_with(&root) || canon == root {
        return None;
    }
    let rel = canon.strip_prefix(&root).ok()?;
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_string()),
            _ => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some((canon, parts.join("/")))
}

fn read_dirs(dir: &Path, cap: usize) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).ok()?;
            meta.is_dir().then_some(path)
        })
        .collect();
    out.sort();
    out.truncate(cap);
    out
}

fn safe_file_in(model: &Path, name: &str) -> bool {
    let path = model.join(name);
    path.is_file()
        && path
            .canonicalize()
            .ok()
            .is_some_and(|canon| canon.starts_with(model))
}

fn model_inputs(model: &Path) -> (Option<Vec<PathBuf>>, Option<Vec<PathBuf>>) {
    // Mirror the host's find_file: first by suffix priority, then lexical
    // order in this directory. Validate the actual winner, never skip an
    // escaping link and advertise a different file than the host will load.
    let mut files: Vec<_> = std::fs::read_dir(model)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.ends_with(".onnx") || name.ends_with("tokens.txt"))
        .filter(|name| model.join(name).is_file())
        .collect();
    files.sort_by(|a, b| Path::new(a).cmp(Path::new(b)));
    let find = |suffix: &str| files.iter().find(|name| name.ends_with(suffix));
    let checked = |names: &[&str]| {
        names.iter().all(|name| safe_file_in(model, name))
            .then(|| names.iter().map(|name| model.join(name)).collect::<Vec<_>>())
    };
    let encoder = find("encoder.int8.onnx").or_else(|| find("encoder.onnx"));
    let decoder = find("decoder.int8.onnx").or_else(|| find("decoder.onnx"));
    let asr = find("tokens.txt").and_then(|tokens| match (encoder, decoder) {
        (Some(e), Some(d)) => checked(&[tokens, e, d]),
        _ if !safe_file_in(model, "lexicon.txt") => find("model.int8.onnx")
            .or_else(|| find("model.onnx"))
            .and_then(|m| checked(&[tokens, m])),
        _ => None,
    });
    let speech = checked(&["model.onnx", "tokens.txt", "lexicon.txt"]);
    (asr, speech)
}

fn model_files(model: &Path) -> (bool, bool) {
    let (asr, speech) = model_inputs(model);
    (asr.is_some(), speech.is_some())
}

// The runner needs the directory for the sidecar, but removal takes exclusive
// locks on individual files. Give the watcher the exact inputs until cleanup.
fn lock_audio_model(model: &Path, speech: bool) -> Result<Vec<plinth_engines::mtp::FileLock>, String> {
    let selected = || {
        let (asr, tts) = model_inputs(model);
        if speech { tts } else { asr }
    };
    let changed = "The selected audio model changed. Refresh the library and try again.";
    let files = selected().ok_or(changed)?;
    let locks = plinth_engines::mtp::lock_paths(&files).map_err(|e| e.to_string())?;
    if selected().as_ref() != Some(&files) {
        return Err(changed.into());
    }
    Ok(locks)
}

fn model_name(repo: &str) -> String {
    let mut name: String = repo
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    while name.ends_with('-') {
        name.pop();
    }
    if name.is_empty() {
        "audio-model".into()
    } else {
        name
    }
}

fn inspect_engine(root: &Path, dir: &Path) -> Option<EngineCandidate> {
    let (canon, id) = display_id(root, dir)?;
    let parts: Vec<&str> = id.split('/').collect();
    if parts.len() != 3 || parts[0] != "engines" || parts[1] != "plinth_audio" {
        return None;
    }
    let record_path = canon.join("engine.json");
    let meta = std::fs::symlink_metadata(&record_path).ok()?;
    if !meta.is_file() || meta.len() > 4096 {
        return None;
    }
    let record: AudioBuildRecord = serde_json::from_slice(&std::fs::read(&record_path).ok()?).ok()?;
    if record.engine != "plinth_audio"
        || record.backend != "cpu"
        || !clean_text(&record.version, 64)
        || record.version.trim() != record.version
    {
        return None;
    }
    let exe_rel = plain_relative(&record.server_exe)?;
    let exe_canon = canon.join(&exe_rel).canonicalize().ok()?;
    if !exe_canon.starts_with(&canon) || !exe_canon.is_file() {
        return None;
    }
    let label = format!("{} - {}", safe_label(parts[2]), record.version);
    let rel_build = plain_relative(&id)?;
    Some(EngineCandidate {
        id,
        label,
        version: record.version,
        rel_build,
        rel_executable: exe_rel,
    })
}

fn scan_candidates(root: &Path) -> Candidates {
    let mut out = Candidates::default();
    let Ok(root) = root.canonicalize() else {
        return out;
    };
    let engine_root = root.join("engines").join("plinth_audio");
    for dir in read_dirs(&engine_root, MAX_CANDIDATES) {
        if let Some(c) = inspect_engine(&root, &dir) {
            out.engines.push(c);
        }
    }
    let models_local = root.join("models").join("local");
    'repos: for repo in read_dirs(&models_local, MAX_CANDIDATES) {
        let repo_name = repo
            .file_name()
            .and_then(|n| n.to_str())
            .map(safe_label)
            .unwrap_or_else(|| "model".into());
        for rev in read_dirs(&repo, MAX_CANDIDATES) {
            let Some((canon, id)) = display_id(&root, &rev) else {
                continue;
            };
            let parts: Vec<&str> = id.split('/').collect();
            if parts.len() != 4 || parts[0] != "models" || parts[1] != "local" {
                continue;
            }
            let (asr, speech) = model_files(&canon);
            if !asr && !speech {
                continue;
            }
            let name = model_name(parts[2]);
            let rev_label = safe_label(parts[3]);
            let label = format!("{repo_name} / {rev_label}");
            if asr {
                out.transcriptions.push(ModelCandidate {
                    id: id.clone(),
                    label: label.clone(),
                    name: name.clone(),
                    dir: canon.clone(),
                });
            }
            if speech {
                out.speech.push(ModelCandidate {
                    id,
                    label,
                    name,
                    dir: canon,
                });
            }
            if out.transcriptions.len() >= MAX_CANDIDATES && out.speech.len() >= MAX_CANDIDATES {
                break 'repos;
            }
        }
    }
    out
}

fn status_value(gateway: Option<(&plinth_engines::gateway::Gateway, bool)>) -> Value {
    let (listening, status) = match gateway {
        Some((gw, open)) => (open && gw.is_listening(), Some(gw.audio_status())),
        None => (false, None),
    };
    let route = |kind: AudioKind| -> Value {
        let entry = match (&status, kind) {
            (Some(s), AudioKind::Transcriptions) => Some(&s.transcriptions),
            (Some(s), AudioKind::Speech) => Some(&s.speech),
            _ => None,
        };
        let managed = gateway.is_some_and(|(gw, _)| gw.managed_audio_owned(kind));
        let configured = entry.is_some_and(|r| r.configured);
        let ready = listening && configured && entry.is_some_and(|r| r.ready);
        let state = if ready {
            "ready"
        } else if managed && !listening {
            "offline"
        } else if managed || configured {
            "pending"
        } else {
            "unconfigured"
        };
        json!({
            "state": state,
            "configured": configured,
            "ready": ready,
            "managed": managed,
        })
    };
    json!({
        "listening": listening,
        "transcriptions": route(AudioKind::Transcriptions),
        "speech": route(AudioKind::Speech),
    })
}

fn candidates_json(c: &Candidates) -> Value {
    let row = |id: &str, label: &str, extra: Option<(&str, &str)>| {
        let mut v = json!({ "id": id, "label": label });
        if let Some((k, val)) = extra {
            v[k] = json!(val);
        }
        v
    };
    json!({
        "engines": c.engines.iter().map(|e| row(&e.id, &e.label, Some(("version", &e.version)))).collect::<Vec<_>>(),
        "transcriptions": c.transcriptions.iter().map(|m| row(&m.id, &m.label, None)).collect::<Vec<_>>(),
        "speech": c.speech.iter().map(|m| row(&m.id, &m.label, None)).collect::<Vec<_>>(),
    })
}

fn validate_id(id: &str) -> Result<(), String> {
    if !clean_text(id, MAX_ID_CHARS)
        || id.contains(['\\', ':', '\0'])
        || id.starts_with('/')
        || id.split('/').any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err("The selected audio library entry is not a valid backend id.".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn audio_hosts_status(app: A<'_>) -> R<Value> {
    let app = app.inner().clone();
    let root = app.library_root().await;
    let candidates = tokio::task::spawn_blocking(move || scan_candidates(&root))
        .await
        .unwrap_or_default();
    let mut out = {
        let slot = app.slot.lock().await;
        match &*slot {
            Slot::Pending(gw) => status_value(Some((gw, true))),
            Slot::Host(h) => status_value(Some((&h.gateway, true))),
            _ => status_value(None),
        }
    };
    out["candidates"] = candidates_json(&candidates);
    Ok(out)
}

fn audio_gateway(slot: &Slot) -> Result<&plinth_engines::gateway::Gateway, String> {
    match slot {
        Slot::Pending(gw) => Ok(gw),
        Slot::Host(h) => Ok(&h.gateway),
        Slot::Failed => Err("The local Plinth gateway could not start, so no audio host can be managed.".into()),
        Slot::Empty => Err("The local Plinth gateway is still starting; try again in a moment.".into()),
    }
}

/// Reserve the root before settings or files change. Never wait for a loading
/// child and never stop one implicitly. Port reservations alone can expire.
pub(super) async fn begin_audio_library_change(app: &App) -> Option<tokio::sync::OwnedRwLockWriteGuard<()>> {
    let guard = app.audio_library.clone().try_write_owned().ok()?;
    let slot = app.slot.lock().await;
    let busy = match &*slot {
        Slot::Pending(gw) => gw.managed_audio_busy(),
        Slot::Host(h) => h.gateway.managed_audio_busy(),
        Slot::Failed | Slot::Empty => false,
    };
    (!busy && app.audio_ports.is_empty()).then_some(guard)
}

#[tauri::command]
pub async fn audio_host_start(app: A<'_>, req: AudioHostReq) -> R<Value> {
    let kind = parse_kind(&req.kind)?;
    validate_id(&req.engine_id)?;
    validate_id(&req.model_id)?;
    let app = app.inner().clone();
    let _library = app.audio_library.try_read()
        .map_err(|_| "The model library is changing. Try again after the switch.")?;
    // Subscribe before scanning so even a stop during preparation wins.
    let mut control = {
        let slot = app.slot.lock().await;
        let gw = audio_gateway(&slot)?;
        if !gw.is_listening() {
            return Err("The local Plinth gateway is not listening, so no audio host can be managed.".into());
        }
        gw.audio_host_control(kind)
    };
    let root = app.library_root().await;
    let scan_root = root.clone();
    let candidates = tokio::task::spawn_blocking(move || scan_candidates(&scan_root))
        .await
        .map_err(|e| format!("The audio library catalog could not be read: {e}"))?;
    let engine_choice = candidates
        .engines
        .iter()
        .find(|e| e.id == req.engine_id)
        .cloned()
        .ok_or_else(|| "That audio engine build is not a backend-confirmed managed build in the current library.".to_string())?;
    let models = match kind {
        AudioKind::Transcriptions => &candidates.transcriptions,
        AudioKind::Speech => &candidates.speech,
    };
    let model_choice = models
        .iter()
        .find(|m| m.id == req.model_id)
        .cloned()
        .ok_or_else(|| "That audio model folder is not a backend-confirmed sherpa-onnx model in the current library.".to_string())?;

    let profile = app.hardware().await;
    let hw = hw::engine_facts(&profile);
    let engine: Arc<dyn Engine> = Arc::new(AudioSidecarEngine::manifest_for(
        engine_choice.rel_build.clone(),
        engine_choice.rel_executable.clone(),
        engine_choice.version.clone(),
        kind == AudioKind::Speech,
    ).with_speech_options(req.tts_voice, req.tts_sid)?);
    let build = engine
        .manifest()
        .resolve(&root)
        .map_err(|b| b.message)?;
    let prepared = Prepared {
        build,
        model: ModelRef {
            name: model_choice.name.clone(),
            format: ModelFormat::SherpaOnnx,
            files: vec![model_choice.dir.clone()],
            companions: Vec::new(),
            total_bytes: 0,
        },
        options: LaunchOptions {
            alias: Some(model_choice.name.clone()),
            tuning: Tuning {
                devices: Some(Devices::Cpu),
                ..Default::default()
            },
            ..Default::default()
        },
        artifacts: Default::default(),
        fingerprint: format!("audio-library-v1:{}:{}", engine_choice.id, model_choice.id),
    };
    let preset = Preset {
        id: PresetId::Balanced,
        label: String::new(),
        summary: String::new(),
    };
    let locks = lock_audio_model(&model_choice.dir, kind == AudioKind::Speech)?;
    let mut request = LaunchRequest::new(engine.clone(), &prepared, &preset, &hw, locks, "plinth_audio");
    request.poll_interval = Some(Duration::from_millis(100));

    let started = control
        .start(Library::new(root), app.audio_ports.clone(), request)
        .await
        .map_err(|e| e.to_string())?;
    let slot = app.slot.lock().await;
    let gw = audio_gateway(&slot)?;
    if !control.published_on(gw) {
        return Err("The audio host or its gateway changed during startup.".into());
    }
    let mut out = status_value(Some((gw, true)));
    out["ok"] = json!(true);
    out["warnings"] = json!(started.warnings);
    drop(slot);
    Ok(out)
}

#[tauri::command]
pub async fn audio_host_stop(app: A<'_>, req: AudioHostKindReq) -> R<Value> {
    let kind = parse_kind(&req.kind)?;
    let app = app.inner().clone();
    let control = {
        let slot = app.slot.lock().await;
        audio_gateway(&slot)?.audio_host_control(kind)
    };
    control.stop().await.map_err(|e| e.to_string())?;
    let slot = app.slot.lock().await;
    let gw = audio_gateway(&slot)?;
    if !control.belongs_to(gw) {
        return Err("The local Plinth gateway changed during shutdown.".into());
    }
    let mut out = status_value(Some((gw, true)));
    out["ok"] = json!(true);
    drop(slot);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn library_change_excludes_preparation_and_releases_after_failure() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_test(dir.path());
        let launch = app.audio_library.try_read().unwrap();
        assert!(begin_audio_library_change(&app).await.is_none());
        drop(launch);
        let change = begin_audio_library_change(&app).await.unwrap();
        assert!(app.audio_library.try_read().is_err());
        assert!(begin_audio_library_change(&app).await.is_none());
        drop(change);
        assert!(app.audio_library.try_read().is_ok());
        assert!(begin_audio_library_change(&app).await.is_some());
    }

    #[test]
    fn managed_audio_locks_all_selected_inputs_and_refuses_maintenance() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        for (speech, names) in [
            (true, &["model.onnx", "tokens.txt", "lexicon.txt"][..]),
            (false, &["small-encoder.int8.onnx", "small-decoder.onnx", "small-tokens.txt"][..]),
            (false, &["model.int8.onnx", "tokens.txt"][..]),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            for name in names {
                std::fs::write(root.join(name), b"fixture").unwrap();
            }
            let held = lock_audio_model(&root, speech).unwrap();
            for name in names {
                assert!(plinth_engines::mtp::maintenance_lock(&root.join(name)).is_err());
            }
            drop(held);
            for name in names {
                let exclusive = plinth_engines::mtp::maintenance_lock(&root.join(name)).unwrap();
                assert!(lock_audio_model(&root, speech).is_err());
                drop(exclusive);
            }
        }
    }

    #[test]
    fn whisper_suffixes_require_a_complete_in_folder_selection() {
        for (encoder, decoder) in [
            ("tiny.en-encoder.onnx", "tiny.en-decoder.onnx"),
            ("small-encoder.int8.onnx", "small-decoder.int8.onnx"),
            ("mini-encoder.int8.onnx", "mini-decoder.onnx"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            std::fs::write(root.join("tiny.en-tokens.txt"), b"tokens").unwrap();
            std::fs::write(root.join(encoder), b"encoder").unwrap();
            assert_eq!(model_files(&root), (false, false));
            std::fs::write(root.join(decoder), b"decoder").unwrap();
            assert_eq!(model_files(&root), (true, false));
        }
    }

    #[cfg(unix)]
    #[test]
    fn whisper_never_substitutes_a_safe_fallback_for_an_escaping_selection() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("model");
        std::fs::create_dir(&root).unwrap();
        for name in ["tokens.txt", "encoder.onnx", "decoder.onnx", "model.onnx"] {
            std::fs::write(root.join(name), b"fixture").unwrap();
        }
        let outside = dir.path().join("outside");
        std::fs::write(&outside, b"outside").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("first-encoder.int8.onnx")).unwrap();
        assert!(!model_files(&root).0);
    }

    fn fixture(root: &Path, engine_record: &str, exe_name: &str, repo: &str, files: &[&str]) -> PathBuf {
        let build = root.join("engines/plinth_audio/fixture");
        std::fs::create_dir_all(&build).unwrap();
        std::fs::write(build.join("engine.json"), engine_record).unwrap();
        std::fs::write(build.join(exe_name), b"fixture").unwrap();
        let model = root.join("models/local").join(repo).join("rev");
        std::fs::create_dir_all(&model).unwrap();
        for file in files {
            std::fs::write(model.join(file), b"fixture").unwrap();
        }
        model
    }

    #[test]
    fn catalog_contains_only_valid_library_records_and_model_layouts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let record = r#"{"engine":"plinth_audio","version":"fixture-1","backend":"cpu","server_exe":"host.exe"}"#;
        let asr = fixture(root, record, "host.exe", "asr", &["tokens.txt", "model.onnx"]);
        let speech = root.join("models/local/speech/rev");
        std::fs::create_dir_all(&speech).unwrap();
        for file in ["model.onnx", "tokens.txt", "lexicon.txt"] {
            std::fs::write(speech.join(file), b"fixture").unwrap();
        }
        // An incomplete model and a record that points outside its build folder are not candidates.
        let _bad_model = root.join("models/local/bad/rev");
        std::fs::create_dir_all(&_bad_model).unwrap();
        std::fs::write(_bad_model.join("tokens.txt"), b"fixture").unwrap();
        let bad_build = root.join("engines/plinth_audio/bad");
        std::fs::create_dir_all(&bad_build).unwrap();
        std::fs::write(
            bad_build.join("engine.json"),
            r#"{"engine":"plinth_audio","version":"fixture-1","backend":"cpu","server_exe":"../escape.exe"}"#,
        )
        .unwrap();
        std::fs::write(root.join("engines/plinth_audio/escape.exe"), b"fixture").unwrap();

        let c = scan_candidates(root);
        assert_eq!(c.engines.len(), 1, "only the valid build is offered");
        assert_eq!(c.engines[0].id, "engines/plinth_audio/fixture");
        assert!(!c.engines[0].id.contains(":\\"));
        assert_eq!(c.transcriptions.len(), 1);
        assert_eq!(c.transcriptions[0].id, "models/local/asr/rev");
        assert_eq!(c.transcriptions[0].dir.canonicalize().unwrap(), asr.canonicalize().unwrap());
        assert_eq!(c.speech.len(), 1);
        assert_eq!(c.speech[0].id, "models/local/speech/rev");
        for m in c.transcriptions.iter().chain(c.speech.iter()) {
            assert!(m.dir.starts_with(root.canonicalize().unwrap()));
        }
        let json = candidates_json(&c);
        let text = json.to_string();
        assert!(!text.contains(&root.to_string_lossy().to_string()), "no absolute path reaches the page: {text}");
    }

    #[test]
    fn speech_options_are_typed_and_omission_is_distinct_from_null() {
        let base = json!({"kind":"speech", "engine_id":"engine", "model_id":"model"});
        let omitted: AudioHostReq = serde_json::from_value(base.clone()).unwrap();
        assert!(omitted.tts_voice.is_none() && omitted.tts_sid.is_none());
        let mut selected = base.clone();
        selected["tts_voice"] = json!(" Voice 甲 ");
        selected["tts_sid"] = json!(0);
        let req: AudioHostReq = serde_json::from_value(selected).unwrap();
        assert_eq!(req.tts_voice.as_deref(), Some(" Voice 甲 "));
        assert_eq!(req.tts_sid, Some(0));
        for (key, value) in [
            ("tts_voice", json!(null)), ("tts_sid", json!(null)), ("tts_sid", json!("0")),
            ("tts_sid", json!(1.5)), ("tts_sid", json!(2147483648_u64)), ("args", json!([])),
        ] {
            let mut invalid = base.clone();
            invalid[key] = value;
            assert!(serde_json::from_value::<AudioHostReq>(invalid).is_err());
        }
    }

    #[test]
    fn request_ids_reject_paths_and_controls_before_any_lookup() {
        for bad in ["C:\\host.exe", "../x", "a/b\\c", "/abs", "", "bad\nline"] {
            assert!(validate_id(bad).is_err(), "{bad:?}");
        }
        assert!(validate_id("engines/plinth_audio/fixture").is_ok());
        assert!(parse_kind("transcriptions").is_ok());
        assert!(parse_kind("speech").is_ok());
        assert!(parse_kind("anything").is_err());
    }
}
