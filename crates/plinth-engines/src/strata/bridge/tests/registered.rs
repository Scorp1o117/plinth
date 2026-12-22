//! Exercise the records produced by library listing, CAS and referenced imports.
use super::*;
use plinth_runtime::library::{ImportSidecar, ReferencedFile, IMPORT_SIDECAR};

fn select_row(f: &Fixture, r: &mut Request) {
    let row = crate::manage::list_library_models(&f.lib)
        .into_iter()
        .find(|row| row.id == r.instance.model.library_id)
        .expect("listed model");
    r.instance.model.name = row.name;
    r.instance.model.size_bytes = row.size_bytes;
    r.instance.model.shards = row.shards;
}

fn library_row(f: &Fixture, r: &mut Request) {
    select_row(f, r);
    let store = crate::instances::InstanceStore::new(&f.lib);
    store.put(&r.instance).unwrap();
    r.instance = store.get(&r.instance.alias).unwrap();
}

#[test]
fn cli_gguf_row_keeps_its_display_name_and_exact_library_id() {
    let f = Fixture::new();
    let m = f.gguf();
    let mut r = f.qwen(&m, None);
    library_row(&f, &mut r);
    assert_eq!(r.instance.model.name, "unlisted");
    let p = r.plan(&f.lib).unwrap();
    assert_eq!(p.definition().unwrap().instance().model.name, "unlisted");
    assert_eq!(p.identity.shards[0].path, "local/example/r1/unlisted.gguf");
}

fn native_hub() -> (Fixture, ModelFiles) {
    use plinth_core::manifest::{ManifestFile, Role, Variant, VariantTag, MANIFEST_SCHEMA};
    let mut f = Fixture::new();
    let rev = "a".repeat(40);
    let key = sha256_bytes(b"renamed.strata");
    f.dir = f.dir.parent().unwrap().join(format!("{rev}-{}", &key[..16]));
    fs::create_dir_all(&f.dir).unwrap();
    let m = f.native();
    let files = m.shards.iter().chain(&m.companions).map(|path| {
        let (sha256, size) = sha256_file(path).unwrap();
        ManifestFile {
            path: inside(&f.dir, path).unwrap(),
            role: if path == m.first() { Role::Weights } else if m.shards.contains(path) {
                Role::Ple
            } else { Role::Tokenizer },
            sha256, size, shared: false,
        }
    }).collect();
    Variant {
        schema: MANIFEST_SCHEMA, id: format!("local/example@{rev}:renamed.strata"),
        family: "fixture".into(), variant: VariantTag::Custom, name: "fixture".into(),
        engines: vec!["strata".into()], files,
    }.save(&f.dir.join(plinth_runtime::library::MANIFEST_FILE)).unwrap();
    (f, m)
}

#[test]
fn cli_native_hub_row_counts_the_package_not_only_launch_shards() {
    let (f, m) = native_hub();
    let mut r = f.qwen(&m, None);
    r.instance.model.library_id = inside(&f.lib.root().join("models"), m.first()).unwrap();
    library_row(&f, &mut r);
    assert_eq!(r.instance.model.name, "renamed");
    assert_eq!(r.instance.model.shards, 1);
    assert_eq!(r.instance.model.size_bytes, m.total_bytes);
    let p = r.plan(&f.lib).unwrap();
    assert_eq!(p.identity.shards.len(), 2);
    assert_eq!(p.definition().unwrap().instance().model.shards, 1);
}

fn in_place(f: &Fixture, source: &Path, files: &[PathBuf]) {
    let referenced = files.iter().map(|p| {
        let (sha256, size) = sha256_file(p).unwrap();
        ReferencedFile { path: inside(source, p).unwrap(), absolute: p.clone(), sha256, size }
    }).collect();
    let side = ImportSidecar {
        schema: 1, source_folder: source.into(), imported_unix: 0, referenced,
    };
    fs::write(f.dir.join(IMPORT_SIDECAR), serde_json::to_vec(&side).unwrap()).unwrap();
}

fn split(f: &Fixture, dir: &Path) -> (ModelFiles, Request) {
    let a = fx::gguf(dir, "set-00001-of-00002.gguf", true, 1);
    let b = fx::gguf(dir, "set-00002-of-00002.gguf", false, 2);
    in_place(f, dir, &[a.clone(), b]);
    let m = ModelFiles::from_gguf(&a).unwrap();
    let mut r = f.direct();
    r.instance.model = f.request(&m, r.source).instance.model;
    r.source = Source::Direct {
        arch: "example".into(), entry: Entry::Model,
        tokenizer: f.dir.join("tokenizer"), family: None,
    };
    (m, r)
}

#[test]
fn referenced_split_keeps_logical_ids_and_physical_locks() {
    let f = Fixture::new();
    let src = tempfile::tempdir().unwrap();
    let (m, r) = split(&f, src.path());
    let p = r.plan(&f.lib).unwrap();
    assert_eq!(p.identity.shards[1].path, "local/example/r1/set-00002-of-00002.gguf");
    assert_eq!(p.launch.prepared.model.files, m.shards);
    spec(&p, 18087).unwrap();
}

#[test]
fn referenced_projector_ple_and_drafter_are_registered_inputs() {
    let f = Fixture::new();
    let src = tempfile::tempdir().unwrap();
    let file = fx::gguf(src.path(), "weights.gguf", false, 2);
    let m = ModelFiles::from_gguf(&file).unwrap();
    let ple = fx::ple_table_gguf(src.path(), "chosen.gguf", 3);
    let proj = fx::gguf(src.path(), "mmproj.gguf", false, 4);
    let draft = src.path().join("mine.pack");
    fs::write(&draft, b"draft").unwrap();
    in_place(&f, src.path(), &[file, ple.clone(), proj.clone(), draft.clone()]);
    fx::stamp_strata_gguf(&f.lib, f._tmp.path(), &m);
    fs::write(f.b.bin_dir.join(crate::vision::READER_EXE), b"reader").unwrap();
    let mut r = f.qwen(&m, Some(ple));
    r.vision_override = true;
    r.options.mmproj = Some(MmprojChoice::File(proj));
    r.options.draft_model = Some(draft);
    let p = r.plan(&f.lib).unwrap();
    assert!(matches!(&p.identity.vision, Vision::File(s) if s.path == "local/example/r1/mmproj.gguf"));
    assert!(matches!(&p.identity.ple, Ple::File(s) if s.path == "local/example/r1/chosen.gguf"));
    assert_eq!(p.identity.draft[0].path, "local/example/r1/mine.pack");
    spec(&p, 18088).unwrap();
}

#[test]
fn separately_imported_external_drafter_uses_its_own_record_and_locks() {
    use crate::instances::DraftFileRef;

    let f = Fixture::new();
    let main_src = tempfile::tempdir().unwrap();
    let main_file = fx::gguf(main_src.path(), "weights.gguf", true, 1);
    let m = ModelFiles::from_gguf(&main_file).unwrap();
    in_place(&f, main_src.path(), std::slice::from_ref(&main_file));
    fx::stamp_strata_gguf(&f.lib, f._tmp.path(), &m);

    let draft_src = tempfile::tempdir().unwrap();
    let pack = draft_src.path().join("separate.pack");
    fs::write(&pack, b"separate draft pack").unwrap();
    let (draft_sha, draft_size) = sha256_file(&pack).unwrap();
    let draft_folder = f.lib.root().join("models/local/example/draft-r1");
    fs::create_dir_all(&draft_folder).unwrap();
    let side = ImportSidecar {
        schema: 1,
        source_folder: draft_src.path().into(),
        imported_unix: 0,
        referenced: vec![ReferencedFile {
            path: "separate.pack".into(),
            absolute: pack.clone(),
            sha256: draft_sha.clone(),
            size: draft_size,
        }],
    };
    fs::write(draft_folder.join(IMPORT_SIDECAR), serde_json::to_vec(&side).unwrap()).unwrap();
    let draft_id = "local/example/draft-r1/separate.pack";
    let (draft_path, draft_files) =
        crate::manage::instance_draft_files(&f.lib, EngineId::Strata, draft_id).unwrap();
    assert_eq!(draft_path, pack);
    assert_eq!(draft_files, [pack.clone()]);

    let mut r = f.qwen(&m, None);
    r.instance.launch.draft_model = Some(draft_id.to_string());
    r.instance.launch.draft_files = vec![DraftFileRef {
        path: draft_path.to_str().unwrap().to_owned(),
        sha256: draft_sha.clone(),
        size_bytes: draft_size,
    }];
    r.options.draft_model = Some(draft_path.clone());
    let plan = r.plan(&f.lib).unwrap();
    assert_eq!(plan.identity.draft[0].path, draft_id);
    assert_eq!(plan.identity.draft[0].sha256, draft_sha);
    assert_eq!(plan.identity.draft[0].size_bytes, draft_size);
    let draft_record = draft_folder.join(IMPORT_SIDECAR);
    assert_eq!(
        plan.launch.prepared.artifacts.get("strata/draft-import-record"),
        Some(&draft_record)
    );
    assert_eq!(config(&plan, 18180)["draft_model"], serde_json::json!(pack));
    assert!(crate::mtp::maintenance_lock(&pack).is_err());
    assert!(crate::mtp::maintenance_lock(&draft_record).is_err());

    fs::write(&draft_record, b"{}").unwrap();
    assert!(spec(&plan, 18181).is_err());
}

#[cfg(target_os = "linux")]
fn referenced_engine(f: &mut Fixture, root: &Path) {
    use crate::engine_build::{import_build, BuildMeta, LinkItem};
    let mut build = f.b.build.clone();
    build.version = "0.1.75".into();
    let exe = PathBuf::from("strata");
    fs::write(root.join(&exe), b"fixture").unwrap();
    let meta = BuildMeta {
        build, commit: None, server_exe_rel: exe, linked_components: vec![],
        external_components: f.b.components.clone().into_iter().collect(),
        library_components: vec![], imported_from: root.into(),
    };
    let item = LinkItem { from: root.into(), to: ".".into() };
    f.b = import_build(&f.lib, &meta, &[item], &NoProgress).unwrap();
    assert_eq!(f.b.mode, types::InstallMode::Referenced);
}

#[cfg(target_os = "linux")]
#[test]
fn referenced_engine_keeps_the_record_and_validates_the_external_package() {
    let mut f = Fixture::new();
    let external = tempfile::tempdir_in("/dev/shm").unwrap();
    referenced_engine(&mut f, external.path());
    let p = f.direct().plan(&f.lib).unwrap();
    assert_eq!(p.launch.prepared.build.build_dir, f.b.root);
    assert_eq!(config(&p, 18089)["exe"], json!(f.b.server_exe));
}

#[cfg(target_os = "linux")]
fn cas_fixture() -> (Fixture, Request, InstanceRegistry) {
    use plinth_core::cas::{Cas, ImportOptions, CopyPolicy};
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let source = fx::gguf(f._tmp.path(), "stored.gguf", true, 1);
    let mut cas = Cas::open(f.lib.root().join("store")).unwrap();
    let blob = cas.import(&source, &ImportOptions::default()).unwrap();
    let named = f.dir.join("stored.gguf");
    cas.materialize(&blob.hash, &named, CopyPolicy::forbid()).unwrap();
    let m = ModelFiles::from_gguf(&named).unwrap();
    fx::stamp_strata_gguf(&f.lib, f._tmp.path(), &m);
    let r = f.qwen(&m, None);
    // Only the recorded interpreter runs. It serves one private fixture endpoint.
    fs::write(&r.package.python, r#"#!/usr/bin/python3 -I
import http.server, pathlib, sys
pathlib.Path(__file__).with_suffix('.started').touch()
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200 if self.path == '/health' else 404)
        self.end_headers()
http.server.HTTPServer(('127.0.0.1',int(sys.argv[sys.argv.index('--port')+1])),Handler).serve_forever()
"#).unwrap();
    fs::set_permissions(&r.package.python, fs::Permissions::from_mode(0o700)).unwrap();
    let registry = InstanceRegistry::new(
        crate::instances::InstanceStore::new(&f.lib),
        Arc::new(crate::port::PortRegistry::new()),
    );
    (f, r, registry)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn cas_hard_link_reaches_real_registry_publication() {
    let (f, mut r, registry) = cas_fixture();
    select_row(&f, &mut r);
    r.instance = registry.create(r.instance).await.unwrap();
    let instance = r.instance.clone();
    let approved = r.plan(&f.lib).unwrap().definition().unwrap();
    let m = ModelFiles::from_gguf(&f.dir.join("stored.gguf")).unwrap();
    let mut fresh = f.qwen(&m, None);
    fresh.instance = instance;
    let p = fresh.plan(&f.lib).unwrap();
    let published = p.start_approved(&registry, &approved).await.unwrap();
    let token = published.token().unwrap();
    let spec = registry.published_spec("agent", token).await;
    registry.stop_generation("agent", token).await.unwrap();
    assert!(spec.is_some());
    assert!(f._tmp.path().join("python.started").exists());
    assert!(registry.published_port("agent").await.is_none());
}

#[test]
fn a_cli_label_cannot_replace_the_selected_file_or_size() {
    let f = Fixture::new();
    let m = f.gguf();
    let mut r = f.qwen(&m, None);
    r.instance.model.name = "another".into();
    assert!(r.plan(&f.lib).is_err());
    let mut r = f.qwen(&m, None);
    r.instance.model.name = "unlisted".into();
    r.instance.model.size_bytes += 1;
    assert!(r.plan(&f.lib).is_err());
}

#[test]
fn native_hub_rejects_wrong_totals_and_same_length_member_changes() {
    let (f, m) = native_hub();
    let mut r = f.qwen(&m, None);
    r.instance.model.library_id = inside(&f.lib.root().join("models"), m.first()).unwrap();
    library_row(&f, &mut r);
    let row = r.instance.model.clone();
    r.instance.model.size_bytes += 1;
    assert!(r.plan(&f.lib).is_err());
    let mut r = f.qwen(&m, None);
    r.instance.model = row;
    fs::write(&m.companions[0], b"[]").unwrap();
    assert!(r.plan(&f.lib).is_err());
}

#[test]
fn an_external_sibling_cannot_borrow_a_registration_or_shadow_a_local_file() {
    let f = Fixture::new();
    let src = tempfile::tempdir().unwrap();
    let (m, r) = split(&f, src.path());
    in_place(&f, src.path(), &m.shards[..1]);
    assert!(r.plan(&f.lib).is_err());
    let (m, r) = split(&f, src.path());
    let p = r.plan(&f.lib).unwrap();
    fs::hard_link(&m.shards[1], f.dir.join(m.shards[1].file_name().unwrap())).unwrap();
    assert!(spec(&p, 18120).is_err());
}

#[test]
fn replacement_with_identical_bytes_requires_fresh_approval() {
    let f = Fixture::new();
    let src = tempfile::tempdir().unwrap();
    let (m, r) = split(&f, src.path());
    let instance = r.instance.clone();
    let p = r.plan(&f.lib).unwrap();
    let approved = p.definition().unwrap();
    let other = src.path().join("old.gguf");
    fs::rename(&m.shards[1], &other).unwrap();
    fs::copy(&other, &m.shards[1]).unwrap();
    assert!(spec(&p, 18122).is_err());
    drop(p);
    let mut fresh = f.direct();
    fresh.instance = instance;
    fresh.source = Source::Direct {
        arch: "example".into(), entry: Entry::Model,
        tokenizer: f.dir.join("tokenizer"), family: None,
    };
    assert!(fresh.plan(&f.lib).unwrap().check_approval(&approved).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn referenced_build_refuses_another_install_root_and_an_escaped_executable() {
    use std::os::unix::fs::symlink;
    let mut f = Fixture::new();
    let external = tempfile::tempdir_in("/dev/shm").unwrap();
    referenced_engine(&mut f, external.path());
    let file = f.b.root.join("engine.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    record["imported_from"] = json!(f._tmp.path());
    fs::write(&file, record.to_string()).unwrap();
    assert!(f.direct().plan(&f.lib).is_err());
    record["imported_from"] = json!(external.path());
    fs::write(&file, record.to_string()).unwrap();
    let p = f.direct().plan(&f.lib).unwrap();
    fs::remove_file(&f.b.server_exe).unwrap();
    symlink(&f.b.components["python"], &f.b.server_exe).unwrap();
    assert!(spec(&p, 18121).is_err());
    assert!(f.direct().plan(&f.lib).is_err());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn cas_equal_copy_is_not_the_selected_blob_and_never_starts() {
    let (f, stale, registry) = cas_fixture();
    let file = f.dir.join("stored.gguf");
    let other = f.dir.join("old");
    fs::rename(&file, &other).unwrap();
    fs::copy(&other, &file).unwrap();
    assert!(stale.plan(&f.lib).is_err());
    // Approve the copy in its own right so we exercise the registry's CAS
    // identity check independently of the earlier digest-cache check.
    let m = ModelFiles::from_gguf(&file).unwrap();
    let mut r = f.qwen(&m, None);
    r.instance = registry.create(r.instance).await.unwrap();
    let p = r.plan(&f.lib).unwrap();
    let approved = p.definition().unwrap();
    let error = p.start_approved(&registry, &approved).await.err().unwrap();
    assert!(error.contains("no longer names the stored weights"), "{error}");
    assert!(!f._tmp.path().join("python.started").exists());
    assert!(registry.published_port("agent").await.is_none());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn approved_cas_name_replaced_before_publication_never_starts() {
    let (f, mut r, registry) = cas_fixture();
    r.instance = registry.create(r.instance).await.unwrap();
    let p = r.plan(&f.lib).unwrap();
    let approved = p.definition().unwrap();
    let file = f.dir.join("stored.gguf");
    fs::remove_file(&file).unwrap();
    fs::write(&file, b"replacement").unwrap();
    assert!(p.start_approved(&registry, &approved).await.is_err());
    assert!(!f._tmp.path().join("python.started").exists());
    assert!(registry.published_port("agent").await.is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn cross_volume_import_and_cli_split_row_use_the_same_source() {
    use std::os::unix::fs::MetadataExt;
    let f = Fixture::new();
    let external = tempfile::tempdir_in("/dev/shm").unwrap();
    let dir = external.path().join("split");
    let a = fx::gguf(&dir, "set-00001-of-00002.gguf", true, 1);
    let b = fx::gguf(&dir, "set-00002-of-00002.gguf", false, 2);
    assert_ne!(a.metadata().unwrap().dev(), f.dir.metadata().unwrap().dev());
    let library = plinth_runtime::library::Library::open(f.lib.root()).unwrap();
    let report = library.import_folder(&dir, &plinth_runtime::progress::NullSink).unwrap();
    assert_eq!(report.bytes_referenced, report.bytes_total);
    let m = ModelFiles::from_gguf(&a).unwrap();
    let mut r = f.direct();
    r.source = Source::Direct {
        arch: "example".into(), entry: Entry::Model,
        tokenizer: f.dir.join("tokenizer"), family: None,
    };
    r.instance.model.library_id = crate::manage::model_id_of_file(&f.lib, &a).unwrap();
    r.instance.model.sha256 = Some(sha256_file(&a).unwrap().0);
    library_row(&f, &mut r);
    assert_eq!(r.instance.model.name, "set");
    assert_eq!(r.instance.model.shards, 2);
    let p = r.plan(&f.lib).unwrap();
    assert_eq!(p.launch.prepared.model.files, m.shards);
    assert_eq!(p.identity.shards[1].path, crate::manage::model_id_of_file(&f.lib, &b).unwrap());
    assert!(crate::mtp::maintenance_lock(&b).is_err());
    fs::remove_file(report.model_dir.join(IMPORT_SIDECAR)).unwrap();
    assert!(spec(&p, 18124).is_err());
}

#[cfg(target_os = "linux")]
async fn referenced_with_blob(
    source: &Path,
) -> (Fixture, InstanceRegistry, PathBuf, PathBuf, Plan, Definition) {
    use std::os::unix::fs::MetadataExt;
    let (f, _, registry) = cas_fixture();
    let named = f.dir.join("stored.gguf");
    let source = &source.join("external");
    fs::create_dir(source).unwrap();
    let file = source.join("stored.gguf");
    fs::copy(&named, &file).unwrap();
    assert_ne!(file.metadata().unwrap().dev(), named.metadata().unwrap().dev());
    let library = plinth_runtime::library::Library::open(f.lib.root()).unwrap();
    let report = library.import_folder(source, &plinth_runtime::progress::NullSink).unwrap();
    assert_eq!(report.bytes_referenced, file.metadata().unwrap().len());
    let record = report.model_dir.join(IMPORT_SIDECAR);
    assert!(record.is_file());
    let tokenizer = f.dir.join("tokenizer");
    fs::create_dir_all(&tokenizer).unwrap();
    fs::write(tokenizer.join("vocab.json"), b"{}").unwrap();
    let model = ModelFiles::from_gguf(&file).unwrap();
    let request = || {
        let mut r = f.request(&model, Source::Direct {
            arch: "example".into(), entry: Entry::Model, tokenizer: tokenizer.clone(), family: None,
        });
        r.package.package = Package::Engine;
        r
    };
    let mut r = request();
    r.instance.model.library_id = crate::manage::model_id_of_file(&f.lib, &file).unwrap();
    r.instance.model.sha256 = crate::model_digest::known(&f.lib, &file);
    select_row(&f, &mut r);
    let cached = crate::instances::resolve_model_identity(&f.lib, &r.instance.model, &NoProgress).unwrap();
    assert_eq!(cached.source, crate::instances::IdentitySource::ContentStore);
    assert_eq!(sha256_file(&cached.path).unwrap(), sha256_file(&file).unwrap());
    assert_ne!(cached.path.metadata().unwrap().dev(), file.metadata().unwrap().dev());
    r.instance = registry.create(r.instance).await.unwrap();
    let mut fresh = request();
    fresh.instance = r.instance.clone();
    let approved = r.plan(&f.lib).unwrap().definition().unwrap();
    let plan = fresh.plan(&f.lib).unwrap();
    plan.check_approval(&approved).unwrap();
    assert_eq!(plan.launch.prepared.model.first(), Some(&file));
    assert!(crate::mtp::maintenance_lock(&file).is_err());
    assert!(crate::mtp::maintenance_lock(&record).is_err());
    (f, registry, file, record, plan, approved)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn referenced_gguf_publishes_the_approved_source_despite_a_matching_blob() {
    let source = tempfile::tempdir_in("/dev/shm").unwrap();
    let (f, registry, file, record, plan, approved) = referenced_with_blob(source.path()).await;
    let published = plan.start_approved(&registry, &approved).await.unwrap();
    let token = published.token().unwrap();
    let spec = registry.published_spec("agent", token).await.unwrap();
    let locked = crate::mtp::maintenance_lock(&file).is_err()
        && crate::mtp::maintenance_lock(&record).is_err();
    registry.stop_generation("agent", token).await.unwrap();
    assert!(locked);
    let cfg: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
    assert!(cfg["args"].as_array().unwrap().windows(2)
        .any(|args| args == [json!("--model"), json!(file)]));
    assert!(f._tmp.path().join("python.started").exists());
    assert!(registry.published_port("agent").await.is_none());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn referenced_gguf_with_cached_bytes_refuses_drift_before_start() {
    for change in [
        "unregistered", "redirect", "record", "replace", "shadow", "binding", "proof",
        "source lock", "record lock",
    ] {
        let source = tempfile::tempdir_in("/dev/shm").unwrap();
        let (f, registry, file, record, mut plan, approved) =
            referenced_with_blob(source.path()).await;
        let copy = source.path().join("copy.gguf");
        fs::copy(&file, &copy).unwrap();
        match change {
            "unregistered" => fs::remove_file(&record).unwrap(),
            "redirect" => plan.launch.prepared.model.files[0] = copy,
            "record" => {
                let bytes = fs::read(&record).unwrap();
                fs::rename(&record, record.with_extension("old")).unwrap();
                fs::write(&record, bytes).unwrap();
            }
            "replace" => fs::rename(&copy, &file).unwrap(),
            "shadow" => {
                fs::copy(&file, record.with_file_name("stored.gguf")).unwrap();
            }
            "binding" => {
                let mut side: ImportSidecar =
                    serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
                side.referenced[0].absolute = copy;
                fs::write(&record, serde_json::to_vec(&side).unwrap()).unwrap();
            }
            "proof" => plan.launch.content = None,
            "source lock" | "record lock" => {
                let path = if change == "source lock" { &file } else { &record };
                let id = plinth_runtime::filelock::identity_of(path).unwrap();
                plan.launch.locks.retain(|lock| lock.identity() != id);
            }
            _ => unreachable!(),
        }
        assert!(plan.start_approved(&registry, &approved).await.is_err(), "{change}");
        assert!(!f._tmp.path().join("python.started").exists(), "{change}");
        assert!(registry.published_port("agent").await.is_none(), "{change}");
    }
}
