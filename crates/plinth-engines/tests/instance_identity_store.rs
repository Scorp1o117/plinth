//! Opt-in workbench persistence, through the actual registry, publish gate and old store.
//! The only child is plinth_fake_engine in a disposable CPU build.
use plinth_core::hash::sha256_bytes;
use plinth_engines::{
    contract::{
        self,
        fake::{FakeConfig, FakeEngine},
        Engine, EngineManifest, Prepared,
    },
    hardware::HardwareFacts,
    instances::{
        identity::{
            store::{recheck, PublishedLaunch},
            Artifacts, EffectiveLaunch, FileStamp, LaunchIdentity, Ple, Vision,
        },
        EngineRef, Instance, InstanceLaunch, InstanceRegistry, InstanceStore, LaunchParams,
        ModelRef,
    },
    port::PortRegistry,
    types::{Backend, EngineId, LaunchOptions, MmprojChoice, Preset, PresetId},
    InputIdentity, Library,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

// Give the loopback helper a real instance engine key without a product exception
// for fake builds. All readiness and failure handling remains the runner's.
struct CpuFixture(FakeEngine, EngineManifest, PathBuf);
impl Engine for CpuFixture {
    fn manifest(&self) -> &EngineManifest {
        &self.1
    }
    fn capabilities(&self, b: &contract::EngineBuild, h: &HardwareFacts) -> contract::Capabilities {
        self.0.capabilities(b, h)
    }
    fn device_set(&self, p: &Prepared, h: &HardwareFacts) -> contract::DeviceSet {
        self.0.device_set(p, h)
    }
    fn launch(
        &self,
        p: &Prepared,
        s: &Preset,
        h: &HardwareFacts,
        port: u16,
    ) -> contract::ContractResult<contract::LaunchSpec> {
        let mut spec = self.0.launch(p, s, h, port)?;
        spec.engine_id = self.1.engine_id.clone();
        Ok(spec)
    }
    fn health<'a>(&'a self, s: &'a contract::LaunchSpec) -> contract::Fut<'a, contract::Health> {
        if self.2.join("edit").is_file() && !self.2.join("seen").exists() {
            let store = InstanceStore::new(&Library::new(&self.2));
            let mut inst = store.get("local").unwrap();
            inst.launch.profile = Some("revised".into());
            store.put(&inst).unwrap();
            if store.get("local").unwrap().launch.profile.as_deref() == Some("revised") {
                fs::write(self.2.join("seen"), b"").unwrap();
            }
        }
        self.0.health(s)
    }
    fn stop(&self, s: &contract::LaunchSpec) -> Option<contract::StopPlan> {
        self.0.stop(s)
    }
}

const MODEL: &str = "owner/repo/main/a.gguf";
fn approval() -> InputIdentity {
    InputIdentity {
        id: sha256_bytes(b"GGUF"),
        hashed: true,
    }
}
fn fixture(root: &Path) -> InstanceRegistry {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let store = InstanceStore::new(&Library::new(root));
    let model = root.join("models").join(MODEL);
    fs::create_dir_all(model.parent().unwrap()).unwrap();
    fs::write(&model, b"GGUF").unwrap();
    if !store.exists("local") {
        let mut inst = Instance::new(
            "local",
            None,
            EngineRef::follow_active(EngineId::LlamaCpp),
            ModelRef {
                sha256: None,
                library_id: MODEL.into(),
                name: "a.gguf".into(),
                size_bytes: 4,
                shards: 1,
            },
            LaunchParams::default(),
        );
        inst.launch.profile = Some("named".into());
        store.put(&inst).unwrap();
    }
    InstanceRegistry::new(store, Arc::new(PortRegistry::new()))
}
fn path(reg: &InstanceRegistry) -> PathBuf {
    reg.library().root().join("launch-identities/local.json")
}

fn prepare(
    reg: &InstanceRegistry,
    inst: &Instance,
    context: u32,
    fail: bool,
) -> (InstanceLaunch, LaunchIdentity) {
    let root = reg.library().root();
    let model = root.join("models").join(MODEL);
    let build = EngineRef::new(EngineId::LlamaCpp, "0.0.0-fake", Backend::Cpu, None);
    let dir = root.join(build.build_dir.as_ref().unwrap());
    fs::create_dir_all(&dir).unwrap();
    let exe = dir.join(format!("helper{}", std::env::consts::EXE_SUFFIX));
    if !exe.exists() {
        fs::copy(env!("CARGO_BIN_EXE_plinth_fake_engine"), &exe).unwrap();
    }
    let fake = FakeEngine::with_config(
        &exe,
        FakeConfig {
            refuse_warmup: fail.then(|| "declined by fixture".into()),
            ..Default::default()
        },
    );
    let mut manifest = fake.manifest().clone();
    manifest.engine_id = EngineId::LlamaCpp.into();
    let options = LaunchOptions {
        alias: Some(inst.alias.clone()),
        context: Some(context),
        ..Default::default()
    };
    let identity = LaunchIdentity {
        build,
        effective: EffectiveLaunch::from_options(
            inst.launch.profile.clone(),
            PresetId::Balanced,
            &options,
        ),
        vision_override: false,
        vision: Vision::Auto(None),
        ple_override: false,
        ple: Ple::Auto(None),
        shards: vec![FileStamp::capture(MODEL, &model).unwrap()],
        companions: vec![],
        tokenizer: vec![],
        draft: vec![],
        artifacts: Artifacts::Direct,
    };
    let prepared = Prepared {
        build: manifest.resolve(root).unwrap(),
        model: contract::ModelRef {
            name: "a.gguf".into(),
            format: contract::ModelFormat::Gguf,
            files: vec![model.clone()],
            companions: vec![],
            total_bytes: 4,
        },
        options,
        artifacts: BTreeMap::new(),
        fingerprint: approval().id,
    };
    let launch = InstanceLaunch {
        engine: Arc::new(CpuFixture(fake, manifest, root.to_owned())),
        prepared,
        preset: Preset {
            id: PresetId::Balanced,
            label: "Balanced".into(),
            summary: "test".into(),
        },
        hw: HardwareFacts {
            gpus: vec![],
            ram_total_bytes: 1 << 30,
            ram_free_bytes: None,
        },
        locks: plinth_engines::mtp::lock_paths(&[model]).unwrap(),
        ready_timeout: Some(Duration::from_secs(15)),
        poll_interval: Some(Duration::from_millis(25)),
        content: None,
    };
    (launch, identity)
}
async fn start(reg: &InstanceRegistry, context: u32) -> (PublishedLaunch, LaunchIdentity) {
    let inst = reg.get("local").await.unwrap().definition;
    let (launch, id) = prepare(reg, &inst, context, false);
    let receipt =
        PublishedLaunch::start_for(reg, &inst, launch, id.clone(), &approval(), &approval())
            .await
            .unwrap();
    assert!(receipt.outcome().published);
    (receipt, id)
}
fn matches(reg: &InstanceRegistry, id: &LaunchIdentity) -> bool {
    let current = reg.store().get("local").unwrap();
    recheck(reg.store(), &current, id, &approval(), &approval()).is_ok()
}
#[tokio::test]
async fn old_reader_and_explicit_settings_survive_a_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let store = reg.store();
    let (receipt, id) = start(&reg, 512).await;
    let current = store.get("local").unwrap();
    let legacy = store.path("local").unwrap();
    let before = fs::read(&legacy).unwrap();
    assert!(!matches(&reg, &id));
    receipt.save(&id, &approval()).unwrap();
    assert_eq!(fs::read(&legacy).unwrap(), before);
    assert_eq!(store.list().instances, vec![current.clone()]);
    assert!(store.list().unusable.is_empty());
    assert_eq!(store.aliases(), ["local"]);
    assert!(matches(&reg, &id));
    reg.stop("local").await.unwrap();
    assert!(matches(&reg, &id));
    let file = id.shards[0].clone();
    for vision in [
        Vision::Off,
        Vision::Auto(Some(file.clone())),
        Vision::File(file.clone()),
    ] {
        assert!(!matches(
            &reg,
            &LaunchIdentity {
                vision,
                ..id.clone()
            }
        ));
    }
    for ple in [Ple::Auto(Some(file.clone())), Ple::File(file)] {
        assert!(!matches(&reg, &LaunchIdentity { ple, ..id.clone() }));
    }
    assert!(!matches(
        &reg,
        &LaunchIdentity {
            vision_override: true,
            ..id.clone()
        }
    ));
    assert!(!matches(
        &reg,
        &LaunchIdentity {
            ple_override: true,
            ..id.clone()
        }
    ));
    let mut profile = id.clone();
    profile.effective.context = Some(2048);
    assert!(!matches(&reg, &profile));
    let mut changed = id.clone();
    changed.shards[0].sha256 = sha256_bytes(b"abcd");
    assert!(!matches(&reg, &changed));
    let mut active = id.clone();
    active.build = EngineRef::new(EngineId::LlamaCpp, "b2", Backend::Cpu, None);
    assert!(!matches(&reg, &active));
    let mut changed = approval();
    changed.id = sha256_bytes(b"abcd");
    for unapproved in [
        changed,
        InputIdentity {
            hashed: false,
            ..approval()
        },
    ] {
        assert!(recheck(store, &current, &id, &unapproved, &approval()).is_err());
        assert!(recheck(store, &current, &id, &approval(), &unapproved).is_err());
        assert!(recheck(store, &current, &id, &unapproved, &unapproved).is_err());
    }
    let stale = store.get("local").unwrap();
    let mut edit = stale.clone();
    edit.launch.profile = Some("edited".into());
    assert!(recheck(store, &edit, &id, &approval(), &approval()).is_err());
    store.put(&edit).unwrap();
    assert!(recheck(store, &stale, &id, &approval(), &approval()).is_err());
    assert!(!matches(&reg, &id));
    store.remove("local").unwrap();
    assert!(recheck(store, &stale, &id, &approval(), &approval()).is_err());
}

#[tokio::test]
async fn a_late_writer_and_failed_publications_never_replace_the_successor() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let (late, id) = start(&reg, 512).await;
    reg.stop("local").await.unwrap();
    let (winner, fresh) = start(&reg, 1024).await;
    winner.save(&fresh, &approval()).unwrap();
    let bytes = fs::read(path(&reg)).unwrap();
    assert!(late.save(&id, &approval()).is_err());
    assert_eq!(fs::read(path(&reg)).unwrap(), bytes);
    assert!(matches(&reg, &fresh));
    assert!(!matches(&reg, &id));
    reg.stop("local").await.unwrap();
    let inst = reg.get("local").await.unwrap().definition;
    let (failed, id) = prepare(&reg, &inst, 2048, true);
    let err = PublishedLaunch::start_for(&reg, &inst, failed, id, &approval(), &approval())
        .await
        .err()
        .unwrap();
    assert!(err.message.contains("declined by fixture"), "{err:?}");
    assert_eq!(fs::read(path(&reg)).unwrap(), bytes);
    assert!(!matches(&reg, &fresh));
}

#[tokio::test]
async fn mismatched_or_unapproved_launch_never_writes_evidence() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let inst = reg.store().get("local").unwrap();
    for i in 0..7 {
        let (mut launch, mut id) = prepare(&reg, &inst, 512, false);
        let mut approved = approval();
        match i {
            0 => approved.hashed = false,
            1 => id.effective.context = Some(2048),
            2 => launch.prepared.build.version = "another".into(),
            3 => id.vision = Vision::Off,
            4 => launch.locks.clear(),
            5 => {
                let copy = temp.path().join("different-revision.gguf");
                fs::write(&copy, b"GGUF").unwrap();
                launch.locks =
                    plinth_engines::mtp::lock_paths(std::slice::from_ref(&copy)).unwrap();
                launch.prepared.model.files[0] = copy;
            }
            _ => approved.id = "a".repeat(64),
        }
        assert!(
            PublishedLaunch::start_for(&reg, &inst, launch, id, &approved, &approval())
                .await
                .is_err()
        );
        assert!(reg.published_port("local").await.is_none());
        assert!(!path(&reg).exists());
    }
    let (receipt, mut id) = start(&reg, 512).await;
    id.vision_override = true;
    assert!(receipt.save(&id, &approval()).is_err());
    assert!(!path(&reg).exists());
    reg.stop("local").await.unwrap();
    let (receipt, id) = start(&reg, 512).await;
    let mut changed = approval();
    changed.id = "b".repeat(64);
    assert!(receipt.save(&id, &changed).is_err());
    assert!(!path(&reg).exists());
    reg.stop("local").await.unwrap();
}

#[tokio::test]
async fn copied_cache_broken_neighbours_and_failed_writes_are_isolated() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let reg = fixture(a.path());
    let (receipt, id) = start(&reg, 512).await;
    receipt.save(&id, &approval()).unwrap();
    reg.stop("local").await.unwrap();
    let cache = path(&reg);
    let bytes = fs::read(&cache).unwrap();
    let inst = reg.store().get("local").unwrap();
    let second = fixture(b.path());
    fs::copy(
        reg.store().path("local").unwrap(),
        second.store().path("local").unwrap(),
    )
    .unwrap();
    fs::create_dir_all(path(&second).parent().unwrap()).unwrap();
    fs::copy(&cache, path(&second)).unwrap();
    assert!(
        !matches(&second, &id),
        "identical alias and legacy bytes in a different library"
    );
    let second = InstanceRegistry::new(second.store().clone(), Arc::new(PortRegistry::new()));
    let (receipt, other_id) = start(&second, 2048).await;
    receipt.save(&other_id, &approval()).unwrap();
    second.stop("local").await.unwrap();
    assert!(matches(&second, &other_id));
    assert!(!matches(&reg, &other_id));
    assert_eq!(fs::read(&cache).unwrap(), bytes);
    let mut neighbour = inst.clone();
    neighbour.alias = "other".into();
    reg.store().put(&neighbour).unwrap();
    fs::copy(&cache, cache.with_file_name("other.json")).unwrap();
    let mut other = id.clone();
    other.effective.alias = Some("other".into());
    assert!(recheck(reg.store(), &neighbour, &other, &approval(), &approval()).is_err());
    assert!(matches(&reg, &id));
    let mut corrupt: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    corrupt["definition"]["identity"]["effective"]["context"] = serde_json::json!(1024);
    fs::write(&cache, serde_json::to_vec(&corrupt).unwrap()).unwrap();
    let mut forged = id.clone();
    forged.effective.context = Some(1024);
    assert!(!matches(&reg, &forged), "valid JSON with a stale checksum");
    for bad in [
        b"{".as_slice(),
        br#"{"schema":999}"#,
        &fs::read(reg.store().path("local").unwrap()).unwrap(),
    ] {
        fs::write(&cache, bad).unwrap();
        assert!(!matches(&reg, &id));
        assert_eq!(fs::read(&cache).unwrap(), bad);
    }
    fs::remove_file(&cache).unwrap();
    fs::write(cache.with_extension("tmp"), bytes).unwrap();
    assert!(
        !matches(&reg, &id),
        "never recover by promoting a staging file"
    );
    fs::create_dir(&cache).unwrap();
    let (receipt, id) = start(&reg, 512).await;
    assert!(receipt.save(&id, &approval()).is_err());
    assert!(cache.is_dir());
    assert!(reg.published_port("local").await.is_some());
    reg.stop("local").await.unwrap();
    fs::remove_dir(&cache).unwrap();
    let (receipt, id) = start(&reg, 512).await;
    receipt.save(&id, &approval()).unwrap();
    reg.stop("local").await.unwrap();
    assert!(matches(&reg, &id));
    assert_eq!(reg.store().aliases(), ["local", "other"]);
}

#[tokio::test]
async fn disk_edit_after_start_is_preserved() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let (receipt, id) = start(&reg, 512).await;
    let mut changed = reg.store().get("local").unwrap();
    changed.launch.context = Some(4096);
    reg.store().put(&changed).unwrap();
    let file = reg.store().path("local").unwrap();
    let before = fs::read(&file).unwrap();
    assert!(receipt.save(&id, &approval()).is_err());
    assert_eq!(fs::read(file).unwrap(), before);
    assert!(!path(&reg).exists());
    reg.stop("local").await.unwrap();
}

#[tokio::test]
async fn identical_projector_bytes_still_preserve_the_choice_and_ple_source() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let projector = temp.path().join("mmproj.gguf");
    let table = temp.path().join("ple.gguf");
    fs::write(&projector, b"test").unwrap();
    fs::write(&table, b"ple").unwrap();
    let proj = FileStamp::capture("mmproj.gguf", &projector).unwrap();
    let ple = FileStamp::capture("ple.gguf", &table).unwrap();
    let mut previous = None;
    for vision in [
        Vision::Auto(Some(proj.clone())),
        Vision::File(proj),
        Vision::Off,
    ] {
        let inst = reg.get("local").await.unwrap().definition;
        let (mut launch, mut id) = prepare(&reg, &inst, 512, false);
        id.vision = vision;
        id.vision_override = true;
        id.ple = Ple::File(ple.clone());
        id.ple_override = true;
        launch.prepared.options.ple_gguf = Some(table.clone());
        launch
            .locks
            .push(plinth_engines::mtp::start_lock(&table).unwrap());
        launch.prepared.options.mmproj = match id.vision {
            Vision::File(_) => Some(MmprojChoice::File(projector.clone())),
            Vision::Off => Some(MmprojChoice::Off),
            Vision::Auto(_) => None,
        };
        if !matches!(id.vision, Vision::Off) {
            launch
                .prepared
                .artifacts
                .insert("mmproj".into(), projector.clone());
            launch
                .locks
                .push(plinth_engines::mtp::start_lock(&projector).unwrap());
        }
        let receipt =
            PublishedLaunch::start_for(&reg, &inst, launch, id.clone(), &approval(), &approval())
                .await
                .unwrap();
        receipt.save(&id, &approval()).unwrap();
        reg.stop("local").await.unwrap();
        assert!(matches(&reg, &id));
        if let Some(old) = previous {
            assert!(!matches(&reg, &old));
        }
        let mut auto = id.clone();
        auto.ple = Ple::Auto(Some(ple.clone()));
        assert!(!matches(&reg, &auto));
        previous = Some(id);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn redirected_directory_cannot_put_schema_two_into_legacy_storage() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let (receipt, id) = start(&reg, 512).await;
    let legacy = reg.store().path("local").unwrap();
    let bytes = fs::read(&legacy).unwrap();
    std::os::unix::fs::symlink(reg.store().dir(), path(&reg).parent().unwrap()).unwrap();
    assert!(receipt.save(&id, &approval()).is_err());
    assert!(!matches(&reg, &id));
    assert_eq!(fs::read(legacy).unwrap(), bytes);
    reg.stop("local").await.unwrap();
}

#[path = "instance_identity_store/publication.rs"]
mod publication;

#[path = "instance_identity_store/live.rs"]
mod live;
