//! Issue #291: a launch's identity is the file, not the folder beside it. Two quantisations in one model folder keep
//! their own launch options apart — the per-model launch file and the default profile belong to the id of the file
//! they were saved for, never to the other file of the folder, and a file that is gone has no launch at all.

use plinth_engines::{
    launchfile::{LaunchFile, LaunchFiles},
    modelmeta::{resolve_launch_with_params, ModelStore},
    Library,
};
use serde_json::json;
use std::path::{Path, PathBuf};

/// A library with `Q8_0` and `Q4_K_M` of one model in its `imported` folder: the folder is not a commit, so every
/// lookup in it is an unpinned one.
fn twins(root: &Path) -> (Library, String, String, PathBuf) {
    let rev = root.join("models").join("local").join("Twins").join("imported");
    std::fs::create_dir_all(&rev).unwrap();
    let q8 = rev.join("Eight-Q8_0.gguf");
    let q4 = rev.join("Eight-Q4_K_M.gguf");
    std::fs::write(&q8, b"GGUF").unwrap();
    std::fs::write(&q4, b"GGUF").unwrap();
    (
        Library::new(root),
        "local/Twins/imported/Eight-Q8_0.gguf".into(),
        "local/Twins/imported/Eight-Q4_K_M.gguf".into(),
        q8,
    )
}

#[test]
fn the_launch_options_of_one_quantisation_are_never_read_for_the_other() {
    let t = tempfile::tempdir().unwrap();
    let (lib, q8, q4, q8_path) = twins(t.path());
    let params = t.path().join("params");

    // The person edited the Q8's parameters and saved them: a per-model launch file keyed by the Q8's id.
    let files = LaunchFiles::new(&params);
    let edited: LaunchFile = serde_json::from_value(json!({
        "schemaVersion": 1, "model": q8, "engine": "llama_cpp", "preset": "balanced",
        "context": 4096, "tuning": { "cache_type": "f16" }
    }))
    .unwrap();
    files.change(&q8, Some(&edited), None, false).unwrap();

    // The Q4 has its own default profile, saved for the Q4's id.
    let store = ModelStore::new(&lib);
    store
        .update(&q4, |m| {
            m.profiles = vec![serde_json::from_value(json!({ "name": "q4-default", "context": 65536 })).unwrap()];
            m.default_profile = Some("q4-default".into());
            Ok(())
        })
        .unwrap();

    // No profile named: each file answers with the options saved for itself.
    let l8 = resolve_launch_with_params(&lib, &q8, None, false, Some(&params)).unwrap();
    assert_eq!(l8.options.context, Some(4096), "the Q8's saved launch file");
    assert_eq!(l8.profile.as_deref(), Some("params-file"), "a launch from the file says so");
    let l4 = resolve_launch_with_params(&lib, &q4, None, false, Some(&params)).unwrap();
    assert_eq!(l4.options.context, Some(65536), "the Q4's own default profile");
    assert_eq!(l4.profile.as_deref(), Some("q4-default"));

    // A named profile is an explicit choice and wins over the file — for the file that holds it.
    store
        .update(&q8, |m| {
            m.profiles = vec![serde_json::from_value(json!({ "name": "explicit", "context": 8192 })).unwrap()];
            Ok(())
        })
        .unwrap();
    let l = resolve_launch_with_params(&lib, &q8, Some("explicit"), false, Some(&params)).unwrap();
    assert_eq!(l.options.context, Some(8192), "a named profile wins over the launch file");
    assert_eq!(l.profile.as_deref(), Some("explicit"));
    // and one file's profile is not another file's: the Q4's default name is refused for the Q8
    assert!(resolve_launch_with_params(&lib, &q8, Some("q4-default"), false, Some(&params)).is_err(), "a profile never travels between files");

    // The Q8's file is gone: its settings cannot be read at all, so no start can apply them to anything.
    std::fs::remove_file(&q8_path).unwrap();
    assert!(store.get(&q8).is_err(), "a model whose file is gone has no settings");
    assert!(resolve_launch_with_params(&lib, &q8, None, false, Some(&params)).is_err(), "and no launch plan");
    // the Q4 is untouched by that
    assert_eq!(resolve_launch_with_params(&lib, &q4, None, false, Some(&params)).unwrap().options.context, Some(65536));
}

#[test]
fn a_launch_file_copied_under_another_model_name_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let (lib, q8, q4, _) = twins(t.path());
    let params = t.path().join("params");
    let files = LaunchFiles::new(&params);
    // The Q8's file, written under the Q4's name: the file names its own model id and is refused whole.
    let wrong: LaunchFile = serde_json::from_value(json!({
        "schemaVersion": 1, "model": q8, "engine": "llama_cpp", "preset": "balanced", "context": 4096
    }))
    .unwrap();
    let target = files.path_for(&q4).unwrap();
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, serde_json::to_vec(&wrong).unwrap()).unwrap();
    let l = resolve_launch_with_params(&lib, &q4, None, false, Some(&params));
    assert!(l.is_err(), "a launch file that names another model is not applied: {l:?}");
}

#[test]
fn another_library_answers_for_its_own_files_only() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (lib_a, q8, _, path_a) = twins(a.path());
    let rev_b = b.path().join("models").join("local").join("Twins").join("imported");
    std::fs::create_dir_all(&rev_b).unwrap();
    let path_b = rev_b.join("Eight-Q4_K_M.gguf");
    std::fs::write(&path_b, b"GGUF").unwrap();
    let lib_b = Library::new(b.path());
    let q4 = "local/Twins/imported/Eight-Q4_K_M.gguf".to_string();
    let store_a = ModelStore::new(&lib_a);
    store_a
        .update(&q8, |m| {
            m.profiles = vec![serde_json::from_value(json!({ "name": "a-default", "context": 12288 })).unwrap()];
            m.default_profile = Some("a-default".into());
            Ok(())
        })
        .unwrap();
    assert_eq!(resolve_launch_with_params(&lib_a, &q8, None, false, None).unwrap().options.context, Some(12288));
    // the same id in the other library is the other library's file, with no saved settings
    assert!(ModelStore::new(&lib_b).get(&q8).is_err());
    assert_eq!(resolve_launch_with_params(&lib_b, &q4, None, false, None).unwrap().options.context, None);
    assert!(path_a.is_file() && path_b.is_file());
}

/// Issue #291 (the report's extra pitfall): the bytes of an import in place stay outside the library, and the model's
/// launch identity is still the file its library folder lists — so a launch profile saved for it (the report's
/// `128k-q8`, set as the default) is read by a launch of that file. A file beside the source that the import did not
/// reference is not this model and gets no identity, so another file is never given this model's options.
#[test]
fn an_import_in_place_keeps_the_launch_identity_and_the_default_profile_of_its_own_file() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let source = root.join("elsewhere").join("Remote");
    let rev = root.join("models").join("local").join("Remote").join("imported");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::create_dir_all(&rev).unwrap();
    let listed = source.join("Remote-Q8_0.gguf");
    std::fs::write(&listed, b"GGUF").unwrap();
    let sidecar = plinth_runtime::library::ImportSidecar {
        schema: 1,
        source_folder: source.clone(),
        imported_unix: 0,
        referenced: vec![plinth_runtime::library::ReferencedFile {
            path: "Remote-Q8_0.gguf".into(),
            absolute: listed.clone(),
            size: 4,
            sha256: "0".repeat(64),
        }],
    };
    std::fs::write(rev.join(plinth_runtime::library::IMPORT_SIDECAR), serde_json::to_vec(&sidecar).unwrap()).unwrap();
    let lib = Library::new(root);

    let id = plinth_engines::manage::model_id_of_file(&lib, &listed).unwrap_or_else(|| panic!("the listed file has the model's id"));
    assert_eq!(id, "local/Remote/imported/Remote-Q8_0.gguf");
    let store = ModelStore::new(&lib);
    store
        .update(&id, |m| {
            m.profiles = vec![serde_json::from_value(json!({ "name": "128k-q8", "context": 131072 })).unwrap()];
            m.default_profile = Some("128k-q8".into());
            Ok(())
        })
        .unwrap();

    // the saved default profile drives a launch of that file (the profile lives in the model's folder, in the library)
    let l = resolve_launch_with_params(&lib, &id, None, false, Some(&root.join("params"))).unwrap();
    assert_eq!((l.options.context, l.profile.as_deref()), (Some(131072), Some("128k-q8")));
    // and one beside the source that the import does not list is not this model: no id, so no profile of its own
    let beside = source.join("Remote-MTP-Q8_0.gguf");
    std::fs::write(&beside, b"GGUF").unwrap();
    assert_eq!(plinth_engines::manage::model_id_of_file(&lib, &beside), None);
    assert_eq!(store.get(&id).unwrap().default_profile.as_deref(), Some("128k-q8"), "the profile is kept");
}
