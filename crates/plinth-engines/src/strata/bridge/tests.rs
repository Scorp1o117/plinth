use super::*;
use crate::{
    adapter::NoProgress,
    instances::{LaunchParams, ModelRef},
    qwen4_tests as fx,
};
use plinth_core::hash::{sha256_bytes, sha256_file};
use std::{fs, path::Path};

mod binding;
mod registered;

struct Fixture {
    _tmp: tempfile::TempDir,
    lib: Library,
    b: InstalledBuild,
    dir: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("library"));
        let b = fx::strata_build(&lib, t.path());
        let dir = lib
            .root()
            .join("models")
            .join("local")
            .join("example")
            .join("r1");
        fs::create_dir_all(&dir).unwrap();
        Self {
            _tmp: t,
            lib,
            b,
            dir,
        }
    }
    fn request(&self, m: &ModelFiles, source: Source) -> Request {
        let first = m.first();
        let name = first.file_name().unwrap().to_str().unwrap().to_string();
        let model = ModelRef {
            library_id: format!("local/example/r1/{name}"),
            name,
            sha256: Some(sha256_file(first).unwrap().0),
            shards: m.shards.len() as u32,
            size_bytes: m.shards.iter().map(|p| p.metadata().unwrap().len()).sum(),
        };
        let launch = LaunchParams {
            profile: Some("custom".into()),
            context: Some(2048),
            extra_args: vec!["--spec".into(), "5".into()],
            ..Default::default()
        };
        let instance = Instance::new(
            "agent",
            Some("My Local Model".into()),
            EngineRef::from_build(&self.b, &self.lib),
            model,
            launch,
        );
        let options = crate::manage::instance_options(&instance).unwrap();
        Request {
            instance,
            source,
            package: PackageKey {
                package: Package::Shape("q4_lite".into()),
                platform: "windows-x86_64".into(),
                variant: "cuda13".into(),
                build_id: "synthetic".into(),
                control_version: "0.1.74".into(),
                build: EngineRef::from_build(&self.b, &self.lib),
                executable: self.b.server_exe.clone(),
                python: self.b.components["python"].clone(),
                control_dir: self.b.components["control_dir"].clone(),
            },
            options,
            profile: Some("custom".into()),
            vision_override: false,
            ple_override: false,
            hw: HardwareFacts::default(),
        }
    }
    fn direct(&self) -> Request {
        let file = self.dir.join("unlisted.strata");
        fs::write(&file, b"native").unwrap();
        let tk = self.dir.join("tokenizer");
        fs::create_dir_all(&tk).unwrap();
        fs::write(tk.join("vocab.json"), b"{}").unwrap();
        let mut r = self.request(
            &fx::model_of(vec![file]),
            Source::Direct {
                arch: "example".into(),
                entry: Entry::Native,
                tokenizer: tk,
                family: Some("control-family".into()),
            },
        );
        r.package.package = Package::Engine;
        r
    }
    fn qwen(&self, m: &ModelFiles, ple: Option<PathBuf>) -> Request {
        qwen4::resolve_content_with_ple(&self.lib, m, ple.as_deref(), &NoProgress).unwrap();
        let approved = qwen4::identity_now_with_ple(&self.lib, m, ple.as_deref()).unwrap();
        assert!(approved.hashed);
        let mut r = self.request(m, Source::Qwen4 { approved });
        r.ple_override = ple.is_some();
        r.options.ple_gguf = ple;
        r
    }
    fn native(&self) -> ModelFiles {
        let pack = self.dir.join("renamed.strata");
        fs::write(&pack, b"pack").unwrap();
        fs::write(self.dir.join(qwen4::NATIVE_PLE.file_name()), b"ple").unwrap();
        fs::create_dir_all(self.dir.join("tokenizer")).unwrap();
        for pin in qwen4::NATIVE_TOKENIZER {
            fs::write(self.dir.join("tokenizer").join(pin.file_name()), b"{}").unwrap();
        }
        let m = qwen4::native_model(&pack).unwrap();
        let inputs = StrataAdapter::tokenizer_inputs_for(&self.b, Some(&m)).unwrap();
        let dir =
            crate::derived::derived_dir(&self.lib, EngineId::Strata, "native-tokenizer", &inputs)
                .unwrap();
        fs::create_dir_all(dir.join("tokenizer")).unwrap();
        fs::write(dir.join("tokenizer/vocab.json"), b"vocab").unwrap();
        plinth_core::fingerprint::write_stamp(&dir, &inputs, &["tokenizer/vocab.json".into()])
            .unwrap();
        fs::write(
            self.b.root.join("engine-component.json"),
            r#"{"version":"0.1.74","files":[]}"#,
        )
        .unwrap();
        crate::strata::components::ensure_view(&self.lib, &self.b).unwrap();
        m
    }
    fn gguf(&self) -> ModelFiles {
        let m = ModelFiles::from_gguf(&fx::gguf(&self.dir, "unlisted.gguf", true, 1)).unwrap();
        fx::stamp_strata_gguf(&self.lib, self._tmp.path(), &m);
        m
    }
}

fn spec(p: &Plan, port: u16) -> pec::ContractResult<pec::LaunchSpec> {
    let l = &p.launch;
    l.engine.launch(&l.prepared, &l.preset, &l.hw, port)
}
fn config(p: &Plan, port: u16) -> Value {
    let s = spec(p, port).unwrap();
    assert_eq!(s.endpoint.alias, "My Local Model");
    assert_eq!(s.endpoint.port, port);
    assert_eq!(s.cwd, PathBuf::from(types::RUN_DIR));
    assert!(s
        .args
        .windows(2)
        .any(|a| a == ["--port", &port.to_string()]));
    assert!(s.args.windows(2).any(|a| a == ["--host", "127.0.0.1"]));
    let cfg: Value = serde_json::from_str(&s.files[0].contents).unwrap();
    assert_eq!(cfg["port"], port);
    assert_eq!(cfg["host"], "127.0.0.1");
    assert!(cfg["args"]
        .as_array()
        .unwrap()
        .windows(2)
        .any(|a| a == [json!("--spec"), json!("5")]));
    cfg
}

#[test]
fn generic_engine_preserves_alias_profile_drafter_and_host_port_without_ple() {
    let f = Fixture::new();
    let mut r = f.direct();
    let draft = f.dir.join("draft.pack");
    fs::write(&draft, b"draft").unwrap();
    r.options.draft_model = Some(draft.clone());
    let inst = r.instance.clone();
    let p = r.plan(&f.lib).unwrap();
    assert!(!p.warnings.is_empty());
    let record =
        Definition::record(inst.clone(), p.identity.clone(), &p.inputs, &p.inputs).unwrap();
    Definition::decode(&record.encode().unwrap())
        .unwrap()
        .recheck(&inst, &p.identity, &p.inputs)
        .unwrap();
    assert_eq!(p.identity.draft.len(), 1);
    assert_eq!(p.identity.effective.profile.as_deref(), Some("custom"));
    let mut cfg = config(&p, 18081);
    assert_eq!(cfg["aliases"], json!(["My Local Model"]));
    assert_eq!(cfg["model_name"], "control-family");
    assert_eq!(cfg["arch"], "example");
    assert_eq!(cfg["drafting"], "dflash2");
    assert!(cfg.get("qwen4_mtp_mode").is_none());
    assert!(!cfg.to_string().contains("ple-gguf"));
    assert!(cfg["args"]
        .as_array()
        .unwrap()
        .windows(2)
        .any(|a| a == [json!("--draft-model"), json!(draft)]));
    cfg["port"] = json!(18082);
    assert_eq!(cfg, config(&p, 18082));
    fs::write(draft, b"other").unwrap();
    assert!(spec(&p, 18083).is_err());
}

#[test]
fn native_vision_is_a_file_not_a_switch_and_off_is_distinct() {
    let f = Fixture::new();
    let m = f.native();
    let vision = f.dir.join(qwen4::NATIVE_VISION.file_name());
    fs::write(&vision, b"red").unwrap();
    let p = f.qwen(&m, None).plan(&f.lib).unwrap();
    assert_eq!(p.identity.tokenizer.len(), 4);
    assert!(matches!(p.identity.vision, Vision::Auto(Some(_))));
    assert!(matches!(p.identity.ple, Ple::Auto(Some(_))));
    let cfg = config(&p, 18101);
    let args = cfg["args"].as_array().unwrap();
    assert!(args
        .windows(2)
        .any(|a| a == [json!("--vision"), json!(vision)]));
    assert!(args
        .windows(2)
        .any(|a| a == [json!("--ple-gguf"), json!(m.shards[1])]));
    assert!(spec(&p, 18102)
        .unwrap()
        .env
        .contains_key("STRATA_COMPONENTS_DIR"));
    let mut request = f.qwen(&m, None);
    request.vision_override = true;
    request.options.mmproj = Some(MmprojChoice::Off);
    let off = request.plan(&f.lib).unwrap();
    assert_eq!(off.identity.vision, Vision::Off);
    assert!(!config(&off, 18103)["args"].to_string().contains("--vision"));
    fs::write(vision, b"sky").unwrap();
    assert!(spec(&p, 18104).is_err());
    assert!(spec(&off, 18105).is_ok());
}
#[test]
fn native_auto_missing_becomes_present_and_missing_ple_or_tokenizer_refuses() {
    let f = Fixture::new();
    let m = f.native();
    let p = f.qwen(&m, None).plan(&f.lib).unwrap();
    assert_eq!(p.identity.vision, Vision::Auto(None));
    fs::write(f.dir.join(qwen4::NATIVE_VISION.file_name()), b"red").unwrap();
    assert!(spec(&p, 18107).is_err());
    let r = f.qwen(&m, None);
    fs::remove_file(&m.companions[1]).unwrap();
    assert!(r.plan(&f.lib).is_err());
    let m = f.native();
    let r = f.qwen(&m, None);
    fs::remove_file(&m.shards[1]).unwrap();
    assert!(r.plan(&f.lib).is_err());
}

#[test]
fn gguf_approval_and_stamped_outputs_are_both_required() {
    let f = Fixture::new();
    let m = f.gguf();
    let mut r = f.qwen(&m, None);
    let Source::Qwen4 { approved } = &mut r.source else {
        unreachable!()
    };
    approved.hashed = false;
    assert!(r.plan(&f.lib).is_err());
    let p = f.qwen(&m, None).plan(&f.lib).unwrap();
    let cfg = config(&p, 18108);
    assert!(cfg["args"]
        .as_array()
        .unwrap()
        .windows(2)
        .any(|a| a == [json!("--ple-gguf"), json!(m.first())]));
    let changed = p.launch.prepared.artifacts["profile"].clone();
    let r = f.qwen(&m, None);
    fs::write(&changed, b"y").unwrap();
    assert!(spec(&p, 18109).is_err());
    let again = r.plan(&f.lib).unwrap();
    assert_ne!(again.identity.artifacts, p.identity.artifacts);
    fs::remove_file(&changed).unwrap();
    assert!(f.qwen(&m, None).plan(&f.lib).is_err());
    assert!(!changed.exists());
}

#[test]
fn explicit_ple_is_separate_from_the_conversion_key() {
    let f = Fixture::new();
    let m = ModelFiles::from_gguf(&fx::gguf(&f.dir, "weights.gguf", false, 2)).unwrap();
    let ple = fx::ple_table_gguf(&f.dir, "chosen.gguf", 3);
    fx::stamp_strata_gguf(&f.lib, f._tmp.path(), &m);
    let r = f.qwen(&m, Some(ple.clone()));
    let p = r.plan(&f.lib).unwrap();
    assert!(matches!(p.identity.ple, Ple::File(_)));
    assert!(config(&p, 18110)["args"]
        .as_array()
        .unwrap()
        .windows(2)
        .any(|a| a == [json!("--ple-gguf"), json!(ple)]));
    let stale = f.qwen(&m, Some(ple.clone()));
    fx::ple_table_gguf(&f.dir, "chosen.gguf", 4);
    assert!(stale.plan(&f.lib).is_err());
    assert!(spec(&p, 18111).is_err());
}

#[test]
fn issue_399_only_blocks_a_known_incompatible_conversion() {
    let f = Fixture::new();
    let m = ModelFiles::from_gguf(&fx::qwen35(&f.dir, "new.gguf")).unwrap();
    let e = f.qwen(&m, None).plan(&f.lib).err().unwrap();
    assert!(e.contains("qwen35") && e.contains("qwen4exp"), "{e}");
    fx::stamp_strata_gguf(&f.lib, f._tmp.path(), &m);
    let p = f.qwen(&m, None).plan(&f.lib).unwrap();
    assert_eq!(p.identity.ple, Ple::Auto(None));
    assert!(!config(&p, 18112)["args"].to_string().contains("--ple-gguf"));
}
#[test]
fn issue_394_reuses_an_explicit_non_pinned_adoption_without_a_conversion() {
    let f = Fixture::new();
    let file = fx::gguf(&f.dir, "different.gguf", true, 9);
    let m = ModelFiles::from_gguf(&file).unwrap();
    let ext = f._tmp.path().join("external");
    fs::create_dir_all(ext.join("run/pack/tokenizer")).unwrap();
    let mut outputs = vec![];
    for name in [
        "trunk40.gguf",
        "pack/dense.bin",
        "pack/tokenizer/tokenizer.json",
        "expert-profile.bin",
    ] {
        let rel = format!("run/{name}");
        fs::write(ext.join(&rel), b"fixture").unwrap();
        outputs.push(json!({"name":rel,"size":7,"sha256":sha256_bytes(b"fixture")}));
    }
    let tools = control::PyEnv::from_build(&f.b).unwrap().tools_dir();
    let hashes: BTreeMap<_, _> = crate::strata::GGUF_TOOLS
        .iter()
        .map(|n| (*n, sha256_file(&tools.join(n)).unwrap().0))
        .collect();
    let ready = ext.join("ready.json");
    fs::write(&ready,json!({"preparedAt":"2026-01-01T00:00:00.000Z","identity":{
        "release":{"product_version":"0.1.74"},"options":{"trunk":40,"compatBf16":true,"expertsBin":false,"profile":[40,256]},
        "source":[{"path":file,"size":file.metadata().unwrap().len(),"sha256":sha256_file(&file).unwrap().0}],"tools":hashes
    },"outputs":outputs}).to_string()).unwrap();
    let report = StrataAdapter::new(f.lib.clone())
        .adopt_gguf(&ready, true, &NoProgress)
        .unwrap();
    let before = fs::read(report.dir.join("build_stamp.json")).unwrap();
    let p = f.qwen(&m, None).plan(&f.lib).unwrap();
    assert_eq!(p.launch.prepared.artifacts["pack"], report.dir.join("pack"));
    config(&p, 18113);
    assert_eq!(
        fs::read(report.dir.join("build_stamp.json")).unwrap(),
        before
    );
}

#[test]
fn explicit_argv_build_control_and_plan_tampering_are_checked() {
    let f = Fixture::new();
    let mut r = f.direct();
    r.options.extra_args.push("--port=12".into());
    assert!(r.plan(&f.lib).is_err());
    let mut r = f.direct();
    r.options.alias = Some("different".into());
    assert!(r.plan(&f.lib).is_err());
    let mut r = f.direct();
    r.instance.engine.version = Some("missing".into());
    assert!(r.plan(&f.lib).is_err());
    let mut p = f.direct().plan(&f.lib).unwrap();
    p.launch.prepared.artifacts.clear();
    assert!(spec(&p, 18114).is_err());
    fs::remove_file(control::PyEnv::from_build(&f.b).unwrap().server_py()).unwrap();
    assert!(f.direct().plan(&f.lib).is_err());
}

#[test]
fn gguf_vision_reader_and_drafter_share_one_control_config() {
    let f = Fixture::new();
    let m = f.gguf();
    let reader = f.b.bin_dir.join(crate::vision::READER_EXE);
    fs::write(&reader, b"reader").unwrap();
    let proj = fx::gguf(&f.dir, "mmproj.gguf", false, 3);
    let draft = f.dir.join("mine.pack");
    fs::write(&draft, b"draft").unwrap();
    let mut r = f.qwen(&m, None);
    r.vision_override = true;
    r.options.mmproj = Some(MmprojChoice::File(proj.clone()));
    r.options.draft_model = Some(draft.clone());
    let p = r.plan(&f.lib).unwrap();
    assert!(matches!(&p.identity.vision, Vision::File(_)));
    let cfg = config(&p, 18115);
    assert_eq!(cfg["vision"]["mmproj"], json!(proj));
    assert_eq!(cfg["vision"]["exe"], json!(reader));
    assert_eq!(cfg["args"].as_array().unwrap().last().unwrap(), "--vision");
    assert_eq!(cfg["draft_model"], json!(draft));
    assert_eq!(cfg["user_args"], json!(["--spec", "5"]));
    fs::remove_file(reader).unwrap();
    assert!(spec(&p, 18116).is_err());
    let mut r = f.qwen(&m, None);
    r.options.mmproj = Some(MmprojChoice::File(proj));
    assert!(r.plan(&f.lib).is_err());
}

#[test]
fn package_key_changes_require_a_new_identity_and_other_shapes_never_request_ple() {
    let f = Fixture::new();
    let mut seen = std::collections::BTreeSet::new();
    for kind in [
        Package::Engine,
        Package::Shape("hy4".into()),
        Package::Shape("inkling2".into()),
        Package::Shape("ling32".into()),
        Package::Shape("nemochonk".into()),
        Package::Dsv41,
        Package::Other("future".into()),
    ] {
        let mut r = f.direct();
        r.package.package = kind;
        let p = r.plan(&f.lib).unwrap();
        assert!(seen.insert(p.inputs.id.clone()));
        assert_eq!(p.identity.ple, Ple::Auto(None));
        assert!(!config(&p, 18117).to_string().contains("ple-gguf"));
    }
    let mut r = f.direct();
    r.package.package = Package::Shape("q4_lite".into());
    assert!(r.plan(&f.lib).is_err());
}

#[test]
fn same_version_and_backend_never_substitute_a_different_directory() {
    let f = Fixture::new();
    let other = f.b.root.with_file_name("another-install");
    fs::create_dir_all(&other).unwrap();
    for path in [f.b.root.join("engine.json"), f.b.server_exe.clone()] {
        fs::copy(&path, other.join(path.file_name().unwrap())).unwrap();
    }
    let second = crate::engine_build::installed_from(&other).unwrap();
    assert_eq!(second.build, f.b.build);
    for build in [&second, &f.b] {
        let mut r = f.direct();
        r.instance.engine = EngineRef::from_build(build, &f.lib);
        r.package.build = r.instance.engine.clone();
        r.package.executable = build.server_exe.clone();
        let plan = r.plan(&f.lib).unwrap();
        assert_eq!(plan.launch.prepared.build.build_dir, build.root);
        assert_eq!(config(&plan, 18123)["exe"], json!(build.server_exe));
    }
}

#[test]
fn exact_build_and_control_are_binding_even_without_a_component_manifest() {
    let f = Fixture::new();
    let mut wrong_build = f.direct();
    wrong_build.package.build.build_dir = Some("engines/strata/other".into());
    assert!(wrong_build.plan(&f.lib).is_err());
    let mut wrong_exe = f.direct();
    wrong_exe.package.executable = f.b.components["python"].clone();
    assert!(wrong_exe.plan(&f.lib).is_err());
    let mut wrong_control = f.direct();
    wrong_control.package.control_dir = f.dir.clone();
    assert!(wrong_control.plan(&f.lib).is_err());
    let mut wrong_python = f.direct();
    wrong_python.package.python = f.b.server_exe.clone();
    assert!(wrong_python.plan(&f.lib).is_err());

    let plan = f.direct().plan(&f.lib).unwrap();
    let control = control::PyEnv::from_build(&f.b).unwrap();
    fs::write(control.server_py(), b"changed").unwrap();
    assert!(spec(&plan, 18122).is_err());
}

#[test]
fn approval_cannot_follow_a_recreated_instance_or_changed_package() {
    let f = Fixture::new();
    let request = f.direct();
    let original = request.instance.clone();
    let plan = request.plan(&f.lib).unwrap();
    let approved = plan.definition().unwrap();
    plan.check_approval(&approved).unwrap();
    drop(plan);

    let mut other = f.direct();
    other.instance = original.clone();
    other.instance.created_at = "2000-01-01T00:00:00.000Z".into();
    assert!(other.plan(&f.lib).unwrap().check_approval(&approved).is_err());

    let mut changed = f.direct();
    changed.instance = original;
    changed.package.build_id = "another-build".into();
    assert!(changed.plan(&f.lib).unwrap().check_approval(&approved).is_err());
}

#[test]
fn no_conversion_on_cache_miss_and_no_forged_install_receipt() {
    let f = Fixture::new();
    let m = ModelFiles::from_gguf(&fx::gguf(&f.dir, "unlisted.gguf", true, 1)).unwrap();
    let r = f.qwen(&m, None);
    let dir = StrataAdapter::new(f.lib.clone())
        .gguf_status_for(&f.b, &m)
        .unwrap()
        .0;
    assert!(r.plan(&f.lib).is_err());
    assert!(!dir.exists());
    let record = f.b.root.join("engine.json");
    let mut j: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    j["manifest"] = json!(true);
    fs::write(record, j.to_string()).unwrap();
    assert!(f.direct().plan(&f.lib).is_err());
}

#[tokio::test]
async fn approved_plan_cannot_start_in_another_library() {
    let f = Fixture::new();
    let plan = f.direct().plan(&f.lib).unwrap();
    let approved = plan.definition().unwrap();
    let other = Library::new(f._tmp.path().join("another-library"));
    let registry = InstanceRegistry::new(
        crate::instances::InstanceStore::new(&other),
        Arc::new(crate::port::PortRegistry::new()),
    );
    let error = plan.start_approved(&registry, &approved).await.err().unwrap();
    assert!(error.contains("different library"), "{error}");
    assert!(!other.root().join("runs").exists());
    assert!(!f.lib.root().join("runs").exists());
}

#[tokio::test]
async fn readiness_keeps_control_errors_and_never_follows_a_redirect() {
    use std::io::{Read, Write};
    let f = Fixture::new();
    let p = f.direct().plan(&f.lib).unwrap();
    for code in [200, 503, 302, 400] {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let s = spec(&p, listener.local_addr().unwrap().port()).unwrap();
        let serve = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap();
            assert!(buf[..n].starts_with(b"GET /health "));
            write!(stream,"HTTP/1.1 {code} stub\r\nConnection: close\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 12\r\n\r\nbad geometry").unwrap();
        });
        let h = p.launch.engine.health(&s).await;
        serve.join().unwrap();
        match (code, h.state) {
            (200, pec::Readiness::Ready) | (503, pec::Readiness::Loading) => {}
            (302 | 400, pec::Readiness::Refused(e)) => assert!(e.message.contains("bad geometry")),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn generic_manifest_binds_program_variant_and_platform_even_for_unknown_gguf() {
    let f = Fixture::new();
    let engine = crate::platform::exe_file("strata");
    fs::write(f.b.root.join(&engine), b"engine").unwrap();
    let record = f.b.root.join("engine.json");
    let mut info: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    info["server_exe"] = json!(&engine);
    fs::write(&record, info.to_string()).unwrap();
    let host = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let manifest = json!({"schema_version":2,"id":"strata-engine","version":"0.1.74","backend":"cuda",
        "platform":host,"variant":"cuda13","entrypoint":engine,"build_id":"synthetic",
        "files":[{"path":engine,"bytes":6,"sha256":sha256_bytes(b"engine")}]});
    fs::write(f.b.root.join("engine-component.json"), manifest.to_string()).unwrap();
    let model = ModelFiles::from_gguf(&fx::qwen35(&f.dir, "non-q4.gguf")).unwrap();
    let tk = f.dir.join("tk");
    fs::create_dir_all(&tk).unwrap();
    fs::write(tk.join("vocab.json"), b"{}").unwrap();
    let request = || {
        let mut r = f.request(
            &model,
            Source::Direct {
                arch: "unlisted".into(),
                entry: Entry::Native,
                tokenizer: tk.clone(),
                family: None,
            },
        );
        r.package.package = Package::Engine;
        r.package.platform = host.clone();
        r.package.executable = f.b.root.join(&engine);
        r
    };
    let p = request().plan(&f.lib).unwrap();
    let cfg = config(&p, 18119);
    assert_eq!(cfg["exe"], json!(f.b.root.join(&engine)));
    assert_eq!(cfg["model_name"], "My Local Model");
    assert_eq!(cfg["args"][0], "--native");
    assert!(!cfg.to_string().contains("ple-gguf"));
    let mut changed = request();
    changed.package.variant = "cuda12".into();
    assert!(changed.plan(&f.lib).is_err());
    fs::write(tk.join("added.json"), b"{}").unwrap();
    assert!(spec(&p, 18120).is_err());
    info["server_exe"] = json!("strata-q4-lite.exe");
    fs::write(record, info.to_string()).unwrap();
    assert!(request().plan(&f.lib).is_err());
}

#[test]
fn effective_device_subset_is_shared_by_control_and_estimation_without_a_capacity_gate() {
    use crate::hardware::{Devices, GpuFacts, GpuVendor};
    let f = Fixture::new();
    let mut r = f.direct();
    r.hw.gpus = (0..3)
        .map(|i| GpuFacts {
            name: format!("synthetic {i}"),
            vendor: GpuVendor::Nvidia,
            vram_total_mib: 1024,
            vram_free_mib: Some(1),
            compute_capability: Some((8, 9)),
            driver_version: None,
            uuid: None,
        })
        .collect();
    r.instance.launch.devices = "0,2".into();
    r.options.tuning.devices = Some(Devices::Cards(vec![0, 2]));
    crate::multigpu::remember_help(
        &f.b.server_exe,
        crate::multigpu::parse_help(
            "  --gpu LIST           run on these GPUs, comma-separated nvidia-smi/PCI indices\n",
        ),
    );
    crate::multigpu::remember_split(&f.b.server_exe, true);
    let p = r.plan(&f.lib).unwrap();
    let l = &p.launch;
    let d = l.engine.device_set_readonly(&l.prepared, &l.hw);
    assert_eq!(d.effective_cards(), Some(&[0usize, 2][..]));
    let cfg = config(&p, 18121);
    assert_eq!(cfg["gpu"], json!([0, 2]));
    assert_eq!(cfg["layer_split"], "auto");
    assert_eq!(spec(&p, 18121).unwrap().env["CUDA_VISIBLE_DEVICES"], "0,2");
    assert!(cfg["args"]
        .as_array()
        .unwrap()
        .windows(2)
        .any(|a| a == [json!("--max-context"), json!("2048")]));
}

#[test]
fn inherited_and_explicit_auto_never_share_launch_approval() {
    let f = Fixture::new();
    let m = f.gguf();
    let original = f.qwen(&m, None);
    let inst = original.instance.clone();
    let base = original.plan(&f.lib).unwrap();
    let record = Definition::record(
        inst.clone(),
        base.identity.clone(),
        &base.inputs,
        &base.inputs,
    )
    .unwrap();
    for (vision, ple) in [(true, false), (false, true)] {
        let mut r = f.qwen(&m, None);
        r.instance = inst.clone();
        r.vision_override = vision;
        r.ple_override = ple;
        let p = r.plan(&f.lib).unwrap();
        assert_eq!(p.identity.vision, base.identity.vision);
        assert_eq!(p.identity.ple, base.identity.ple);
        assert!(base.inputs.same_inputs(&p.inputs));
        assert!(record.recheck(&inst, &p.identity, &p.inputs).is_err());
    }
}
