//! The desktop's explicit Basalt approval page path.
//!
//! The Prepare screen shows a Basalt plan and the user approves its content identity. This module
//! carries that exact approval into [`BasaltLaunchPlan::prepare_approved`] and then publishes the
//! prepared launch through [`PublishedLaunch`] as a temporary registry route, without writing a
//! schema-one instance definition or manufacturing a schema-two approval for legacy instances.
//! Only Basalt conversions take this path; every other engine and the saved-instance path keep
//! their existing behaviour.

use super::*;
use crate::real::instances::{self, AdoptionWatch, Instances};
use plinth_engines::{
    adapter::NoProgress,
    basalt::bridge::{BasaltEngine, BasaltLaunchPlan},
    host::RunReport,
    instances::{
        identity::{store::PublishedLaunch, LaunchIdentity},
        EngineRef, Instance as DefinitionV1, InstanceLaunch, LaunchParams, ModelRef as DefinitionModelRef,
    },
    model_digest,
    supervisor::InstanceStatus,
    types::{InputIdentity, LaunchSpec, Preset},
};

fn changed(detail: impl ToString) -> UiErr {
    UiErr::of(Coded::new(Code::InstanceInvalid).with("detail", detail.to_string()))
}

fn clean_error(e: &plinth_engines::Error) -> UiErr {
    errors::from_engines(e)
}

fn current_identity(lib: &EngLibrary, plan: &plinth_engines::PrepPlan) -> InputIdentity {
    if plan.native_pack.is_some() {
        plinth_engines::qwen4::input_identity(lib, &plan.model)
    } else {
        plinth_engines::qwen4::basalt_input_identity_now(
            lib,
            &plan.model,
            plan.options.mmproj.as_ref(),
        )
    }
}

async fn retire_route(
    layer: &Instances, alias: &str, token: plinth_engines::runner::RunnerToken,
) -> Result<(), UiErr> {
    let outcome = layer.registry.stop_generation(alias, token).await.map_err(|e| UiErr::of(e.coded()))?;
    if let Some(failure) = outcome.error {
        return Err(UiErr::of(failure.manage_error().coded()));
    }
    Ok(())
}

type RestartRequest = workbench::Request<Arc<dyn EngineAdapter>>;

fn active_build(req: &RestartRequest) -> Result<BuildRef, UiErr> {
    let pointer = plinth_engines::active::read(&req.library, EngineId::Basalt)
        .ok_or_else(|| changed("missing active Basalt build"))?;
    req.route.installed().into_iter()
        .find(|b| b.root.starts_with(req.library.root()) && plinth_engines::active::dir_name(b) == pointer.active)
        .map(|b| b.build).ok_or_else(|| changed("the active Basalt build is unavailable"))
}

/// An engine update cannot approve another model, a new projector, or a conversion.
pub(super) fn preflight(req: &RestartRequest, approved: &InputIdentity, expected: &str) -> Result<(), UiErr> {
    let mut opts = req.opts.clone();
    let build = active_build(req)?;
    if build.version != expected {
        return Err(changed("the active Basalt build changed during the update"));
    }
    opts.build = Some(build.clone());
    let plan = req.route.plan_for_hardware(&req.model, &opts, &req.hw).map_err(|e| clean_error(&e))?;
    if plan.build.build != build {
        return Err(changed("the Basalt plan did not select the updated build"));
    }
    plinth_engines::qwen4::check_against_approved(approved, &plan).map_err(|e| clean_error(&e))?;
    let ready = req.route.prepared_readonly(&plan).map_err(|e| clean_error(&e))?;
    plinth_engines::basalt::bridge::bind_prepared(ready).map_err(|e| clean_error(&e))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn resume(
    req: &RestartRequest, host: &Arc<EngineHost>, layer: &Arc<Instances>, build: Option<BuildRef>,
    approved: &InputIdentity, prior: &LaunchIdentity,
    expected: &plinth_engines::active::ActivePointer, cancelled: impl Fn() -> bool + Sync,
) -> Result<Option<workbench::Outcome>, UiErr> {
    let mut opts = req.opts.clone();
    opts.build = Some(match build { Some(old) => old, None => active_build(req)? });
    let hw = host.hardware_after_stop(&req.hw);
    let result = start(host, layer, req.route.clone(), &req.model, &opts, req.preset,
        req.profile.clone(), &hw, req.library.root(), &req.id, approved, Some((prior, expected)), &cancelled).await?;
    Ok(result.map(|(report, watch, restart)| workbench::Outcome::Started(report, watch, restart)))
}

// An update may change the build, never the client-facing name of the
// approved session. A withdrawn or edited name needs a fresh launch.
fn restart_alias(opts: &LaunchOptions, previous: Option<&str>) -> Result<String, UiErr> {
    previous.filter(|name| opts.alias.as_deref() == Some(*name))
        .map(str::to_owned)
        .ok_or_else(|| changed("the approved Basalt route changed before restart"))
}

/// Prepare and publish one explicitly approved Basalt plan.
///
/// The caller holds the host operation lock and the library switch guard. Validation and
/// preparation complete before the old resident is touched; an invalid or changed approval
/// therefore leaves the running instance and its page untouched.
#[allow(clippy::too_many_arguments)]
pub(super) async fn start(
    host: &Arc<EngineHost>,
    layer: &Arc<Instances>,
    adapter: Arc<dyn EngineAdapter>,
    model: &ModelFiles,
    opts: &LaunchOptions,
    preset_id: PresetId,
    profile: Option<String>,
    hw: &HardwareFacts,
    root: &Path,
    model_id: &str,
    approved: &InputIdentity,
    restart: Option<(&LaunchIdentity, &plinth_engines::active::ActivePointer)>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Option<(RunReport, AdoptionWatch, workbench::Restart)>, UiErr> {
    let lib = layer.library.clone();
    let (prior, selection) = restart.unzip();
    let expected_host = host.running().map(|r| r.generation);
    let resident = host.adopted_run();
    if prior.is_some() && (expected_host.is_some() || resident.is_some() || host.supervisor.status().await.is_some()) {
        return Err(UiErr::of(Coded::new(Code::SwitchBusy)));
    }
    if !super::same_host_root(layer.library.root(), root) {
        return Err(changed(
            "the approved Basalt launch belongs to another library; nothing was started",
        ));
    }
    if !approved.approvable() {
        let e = plinth_engines::qwen4::hold_to_approved(Some(approved), None, model)
            .expect_err("an unapprovable identity is refused");
        return Err(clean_error(&e));
    }

    let seed = serde_json::to_string(&json!({
        "engine": "basalt-approved",
        "approved": approved.id,
        "model": model_id,
        "preset": preset_id,
        "profile": profile,
        "build": opts.build,
        "mmproj": opts.mmproj,
        "context": opts.context,
        "gpu_layers": opts.gpu_layers,
        "n_cpu_moe": opts.n_cpu_moe,
        "embedding": opts.embedding,
        "extra_args": opts.extra_args,
        "tuning": opts.tuning,
    }))
    .unwrap_or_else(|_| approved.id.clone());
    let alias = match prior {
        Some(old) => restart_alias(opts, old.effective.alias.as_deref())?,
        None => format!(
            "basalt-approved-{}",
            &plinth_core::hash::sha256_bytes(seed.as_bytes())[..16]
        ),
    };
    let mut launch_opts = opts.clone();
    launch_opts.alias = Some(alias.clone());

    // Resolve the plan from the files as they are now; `prepare_approved` holds it to the
    // approval shown on the Prepare page before the Python check or any conversion side effect.
    let mut plan = adapter
        .plan_for_hardware(model, &launch_opts, hw)
        .map_err(|e| clean_error(&e))?;
    plan = adapter
        .resolve_inputs(plan, &NoProgress)
        .map_err(|e| clean_error(&e))?;
    let first = model
        .shards
        .first()
        .ok_or_else(|| changed("the approved Basalt model has no file"))?;
    let first_sha = model_digest::known(&lib, first)
        .or_else(|| plinth_core::hash::sha256_file(first).ok().map(|(sha, _)| sha))
        .ok_or_else(|| changed("the approved Basalt model could not be read"))?;
    let total_bytes = model
        .shards
        .iter()
        .map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
        .sum::<u64>();
    let file_name = model_id
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("model.gguf")
        .to_string();
    let definition = DefinitionV1::new(
        alias.clone(),
        None,
        EngineRef::from_build(&plan.build, &lib),
        DefinitionModelRef {
            sha256: Some(first_sha),
            library_id: model_id.to_string(),
            name: file_name,
            size_bytes: total_bytes,
            shards: model.shards.len() as u32,
        },
        LaunchParams {
            preset: preset_id,
            profile: profile.clone(),
            context: launch_opts.context,
            devices: launch_opts
                .tuning
                .devices
                .clone()
                .unwrap_or_default()
                .to_string(),
            gpu_layers: launch_opts.gpu_layers,
            n_cpu_moe: launch_opts.n_cpu_moe,
            embedding: launch_opts.embedding,
            extra_args: launch_opts.extra_args.clone(),
            tuning: serde_json::to_value(&launch_opts.tuning).ok(),
            ..Default::default()
        },
    );
    let steps = plan.steps.clone();
    let notes = plan.warnings.clone();
    // Capture launch-scoped evidence while holding the exact planned input locks.
    let mut lock_paths = model.shards.clone();
    lock_paths.extend(model.companions.iter().cloned());
    if !plinth_engines::basalt::native_pack::is_basalt_pack(model) {
        if let Some(projector) =
            plinth_engines::vision::resolve(model.first(), plan.options.mmproj.as_ref()).file
        {
            lock_paths.push(projector);
        }
    }
    let locks = plinth_engines::mtp::lock_paths(&lock_paths).map_err(|e| clean_error(&e))?;
    // The whole locked set must be free of an unfinished MTP recovery (and of a live
    // upgrade) before preparation or conversion can read or write any of it.
    if let Some(why) = plinth_engines::mtp::start_refusal_for(&lock_paths) {
        return Err(clean_error(&plinth_engines::Error::Unsupported(why)));
    }
    let plan_obj = if prior.is_some() {
        if launch_opts.build.as_ref() != Some(&plan.build.build) {
            return Err(changed("the Basalt restart build changed"));
        }
        BasaltLaunchPlan::resume_approved(&lib, adapter.as_ref(), &definition, &plan, approved)
    } else {
        BasaltLaunchPlan::prepare_approved(&lib, adapter.as_ref(), &definition, &plan, approved,
            plan.options.mmproj.as_ref(), &NoProgress)
    }.map_err(|e| clean_error(&e))?;
    let identity: LaunchIdentity = plan_obj.identity().clone();
    if prior.is_some_and(|old| old.shards != identity.shards || old.companions != identity.companions
        || old.vision != identity.vision || (old.build == identity.build && old.artifacts != identity.artifacts))
    {
        return Err(changed("the approved Basalt restart inputs changed"));
    }
    let prepared = plan_obj.prepared.clone();
    let engine = BasaltEngine::for_build_shared(adapter.clone(), &plan.build);
    let preset = adapter
        .presets()
        .into_iter()
        .find(|p| p.id == preset_id)
        .unwrap_or(Preset {
            id: preset_id,
            label: preset_id.as_str().to_string(),
            summary: String::new(),
        });
    let launch = InstanceLaunch {
        engine: Arc::new(engine),
        content: Some(plan_obj.content.clone()),
        prepared: prepared.clone(),
        preset,
        hw: hw.clone(),
        locks,
        ready_timeout: Some(StartOptions::configured().ready_timeout),
        poll_interval: None,
    };
    let now = current_identity(&lib, &plan);
    plinth_engines::qwen4::hold_to_approved(Some(approved), Some(&now), &plan.model)
        .map_err(|e| clean_error(&e))?;

    // Validate and claim the successor before touching the resident. An alias is
    // never authority to stop the runner found there (it may even be persistent).
    host.check_workbench_switch().await.map_err(|e| clean_error(&e))?;
    PublishedLaunch::check_workbench(&layer.store, &definition, &launch, &identity).map_err(changed)?;
    let registry = &layer.registry;
    if let Some(ad) = resident.as_ref().filter(|ad| ad.alias == alias) {
        // A repeated approval is already served only if the host, live generation,
        // prepared inputs, approval, command and publication all still agree.
        if !layer.store.exists(&alias) && PublishedLaunch::adopt_live(
            registry, ad.runner_token(), host, expected_host, &alias, &launch, &identity, approved, &now,
        ).as_ref() == Some(ad) {
            return Ok(None);
        }
        return Err(changed("the current Basalt publication no longer matches this approval"));
    }
    if cancelled() {
        return Ok(None);
    }
    let token = registry.register_approved_session_checked(definition.clone(), host, selection)
        .await.map_err(|e| UiErr::of(e.coded()))?;
    let reserved = async {
        let watch = instances::subscribe_adoption(layer, &alias)
            .await.ok_or_else(|| changed("the approved Basalt route disappeared"))?;
        if watch.runner.token() != token || host.running().map(|r| r.generation) != expected_host
            || host.adopted_run() != resident
        {
            return Err(changed("the resident or the approved route changed during preparation"));
        }
        let now = current_identity(&lib, &plan);
        plinth_engines::qwen4::hold_to_approved(Some(approved), Some(&now), &plan.model)
            .map_err(|e| clean_error(&e))?;
        if let Some(ad) = &resident {
            host.stop_adopted_for_switch(ad).await.map_err(|e| clean_error(&e))?;
        } else if host.supervisor.status().await.is_some() {
            host.stop_supervised_for_workbench(expected_host).await.map_err(|e| clean_error(&e))?;
        }
        Ok((watch, now))
    }.await;
    let (watch, now) = match reserved {
        Ok(v) => v,
        Err(e) => {
            registry.retire_workbench(&alias, token).await;
            return Err(e);
        }
    };

    if cancelled() {
        registry.retire_workbench(&alias, token).await;
        return Ok(None);
    }
    let adopt_engine = launch.engine.clone();
    let adopt_prepared = launch.prepared.clone();
    let adopt_preset = launch.preset.clone();
    let adopt_hw = launch.hw.clone();
    let adopt_ready = launch.ready_timeout;
    let adopt_poll = launch.poll_interval;
    let receipt = match PublishedLaunch::start_approved_session(
        registry, token, &definition, launch, identity.clone(), approved, &now,
    ).await {
        Ok(receipt) => receipt,
        Err(e) => {
            // A failed launch may already have advanced the runner. The registry
            // handles that generation under its lifecycle lock.
            registry.retire_workbench(&alias, token).await;
            return Err(UiErr::of(e.coded()));
        }
    };
    let live_token = receipt.token().ok_or_else(|| changed("the approved Basalt runner disappeared"))?;
    // All fallible work after launch uses this receipt's token for cleanup.
    // Adoption is last, so a failed check cannot publish a broken page.
    let publication = async {
        let now_after = current_identity(&lib, &plan);
        plinth_engines::qwen4::hold_to_approved(Some(approved), Some(&now_after), &plan.model)
            .map_err(|e| clean_error(&e))?;
        receipt.save(&identity, &now_after).map_err(changed)?;
        let launch_for_adopt = InstanceLaunch {
            engine: adopt_engine,
            content: Some(plan_obj.content),
            prepared: adopt_prepared.clone(),
            preset: adopt_preset,
            hw: adopt_hw,
            locks: plinth_engines::mtp::lock_paths(&lock_paths).map_err(|e| clean_error(&e))?,
            ready_timeout: adopt_ready,
            poll_interval: adopt_poll,
        };
        let (view, actual) = watch.runner.view_with_token();
        if actual != live_token || !view.is_published() {
            return Err(changed("the approved Basalt runner changed before publication"));
        }
        let spec = registry.published_spec(&alias, live_token)
            .await.ok_or_else(|| changed("the published Basalt command changed"))?;
        let port = view.port.ok_or_else(|| changed("the approved Basalt runner has no port"))?;
        let pid = view.pid.ok_or_else(|| changed("the approved Basalt runner has no pid"))?;
        let run_dir = view.run_dir.ok_or_else(|| changed("the approved Basalt runner has no run directory"))?;
        let adopted = PublishedLaunch::adopt_live(
            registry, live_token, host, None, &alias, &launch_for_adopt, &identity, approved, &now_after,
        ).ok_or_else(|| changed("could not verify this live approved Basalt launch"))?;
        Ok((adopted, port, pid, run_dir, view.started_at, spec))
    }.await;
    let (adopted, port, pid, run_dir, started_at, spec) = match publication {
        Ok(v) => v,
        Err(e) => {
            retire_route(layer, &alias, live_token).await?;
            return Err(e);
        }
    };
    let status = InstanceStatus {
        id: super::adopted_page_token(&adopted),
        engine: EngineId::Basalt,
        alias: alias.clone(),
        port,
        pid: Some(pid),
        run_dir,
        started_at: started_at.unwrap_or_default(),
        state: InstanceState::Ready,
    };
    let launch_spec = LaunchSpec {
        engine: EngineId::Basalt,
        command: spec.executable,
        args: spec.args,
        env: spec.env,
        env_clear: false,
        cwd: spec.cwd,
        endpoint: spec.endpoint,
        files: spec.files,
    };
    let report = RunReport {
        status,
        spec: launch_spec,
        explanation_steps: steps,
        native_messages: false,
        notes,
        options: adopt_prepared.options,
    };
    let req = workbench::Request {
        route: adapter, library: lib, id: model_id.to_owned(), model: model.clone(),
        opts: launch_opts, preset: preset_id, profile, hw: hw.clone(), shards: None,
    };
    let restart = workbench::Restart::basalt(adopted, req, approved.clone(), identity);
    Ok(Some((report, watch, restart)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::real::state::Slot;
    use plinth_engines::{
        basalt::{self, BasaltAdapter},
        gateway::{Gateway, GatewayConfig},
        instances::{InstanceLauncher, LaunchFut},
        library::Library,
        manage::ManageError,
        model_digest,
    };
    use plinth_hub::gguf::builder::{GgufBuilder, V};
    use std::collections::BTreeMap;

    struct NeverLauncher;
    impl InstanceLauncher for NeverLauncher {
        fn prepare<'a>(
            &'a self,
            _definition: &'a plinth_engines::instances::Instance,
        ) -> LaunchFut<'a, Result<plinth_engines::instances::InstanceLaunch, ManageError>> {
            Box::pin(async {
                Err(ManageError::new(
                    500,
                    Code::Internal,
                    "fixture launcher is not used by the approved Basalt session route",
                ))
            })
        }
    }

    fn pid_alive(pid: u32) -> bool {
        #[cfg(windows)]
        {
            plinth_engines::job::process_alive(pid)
        }
        #[cfg(target_os = "linux")]
        {
            std::path::Path::new(&format!("/proc/{pid}")).exists()
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            let r = unsafe { kill(pid as i32, 0) };
            r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(1)
        }
    }

    fn fake_python_example() -> PathBuf {
        let me = std::env::current_exe().unwrap();
        for a in me.ancestors().skip(1) {
            for name in ["fake_python.exe", "fake_python"] {
                let p = a.join("examples").join(name);
                if p.is_file() {
                    return p;
                }
            }
        }
        panic!(
            "the self-built fake_python example was not found above {}; build it with `cargo build -p plinth-engines --example fake_python`",
            me.display()
        );
    }

    fn blackwell_profile() -> plinth_runtime::HardwareProfile {
        let gpu = plinth_runtime::hardware::GpuInfo {
            name: "synthetic RTX 5070 Ti".into(),
            vendor: plinth_runtime::hardware::GpuVendor::Nvidia,
            integrated: false,
            virtual_display: false,
            vram_total_mib: Some(16_303),
            vram_free_mib: Some(16_000),
            driver_version: Some("621.40".into()),
            compute_capability: Some("12.0".into()),
            pci_bus_id: None,
            uuid: None,
            source: plinth_runtime::hardware::GpuSource::NvidiaSmi,
        };
        plinth_runtime::HardwareProfile {
            cpu: None,
            memory: Some(plinth_runtime::hardware::MemoryInfo {
                total_bytes: 32 << 30,
                free_bytes: 16 << 30,
            }),
            gpus: vec![gpu],
            cuda_driver_version: Some("13.1".into()),
            volumes: vec![],
            os: None,
            summary: Default::default(),
            notes: vec![],
            probe_ms: 0,
        }
    }

    fn gguf(arch: &str, marker: &str, tensor_name: &str) -> Vec<u8> {
        let mut b = GgufBuilder::new()
            .kv("general.architecture", V::Str(arch.into()))
            .kv("general.name", V::Str(marker.into()));
        if arch == "qwen4exp" {
            b = b
                .kv("qwen4exp.block_count", V::U32(41))
                .kv("qwen4exp.context_length", V::U32(4096));
        }
        b.tensor(tensor_name, &[4, 4], 0).build(64)
    }

    fn fixture(t: &tempfile::TempDir) -> (Library, PathBuf, PathBuf) {
        let fake = fake_python_example();
        let lib = Library::new(t.path().join("lib"));
        let build_root = lib.build_dir(EngineId::Basalt, "v0.8.0-cuda13");
        let bin = build_root.join("src/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let basalt_exe = bin.join("basalt.exe");
        std::fs::copy(&fake, &basalt_exe).unwrap();
        let python = build_root.join("python.exe");
        std::fs::copy(&fake, &python).unwrap();
        std::fs::create_dir_all(build_root.join("tools")).unwrap();
        std::fs::write(build_root.join("tools/model_file.py"), "VERSION = 2\n").unwrap();
        let converter = build_root.join("converter");
        for name in basalt::CONVERTER_FILES {
            let p = converter.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, format!("# fixture converter placeholder {name}\n")).unwrap();
        }
        std::fs::write(
            build_root.join("engine.json"),
            json!({
                "engine": "basalt", "version": "v0.8.0", "backend": "cuda13", "commit": null,
                "mode": "downloaded", "server_exe": "src/bin/basalt.exe", "bin_dir": "src/bin",
                "components": {"python": python, "converter_dir": converter},
                "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
            })
            .to_string(),
        )
        .unwrap();

        let model_dir = lib.root().join("models/local/approved/main");
        std::fs::create_dir_all(&model_dir).unwrap();
        let model_path = model_dir.join("Model.gguf");
        std::fs::write(&model_path, gguf("qwen4exp", "approved model", "blk.0.attn_q.weight")).unwrap();
        let projector = model_dir.join("mmproj-F16.gguf");
        std::fs::write(&projector, gguf("clip", "projector A", "fixture.projector")).unwrap();
        let model = ModelFiles::from_gguf(&model_path).unwrap();
        plinth_engines::qwen4::resolve_content(&lib, &model, &NoProgress).unwrap();
        model_digest::ensure(&lib, "fixture projector", &projector, &NoProgress).unwrap();
        write_pack(&lib, &model, Some(&projector));
        (lib, model_path, build_root)
    }

    fn write_pack(lib: &Library, model: &ModelFiles, projector: Option<&Path>) {
        let adapter = BasaltAdapter::new(lib.clone());
        let build = adapter.installed().into_iter().next().expect("fake Basalt build");
        let inputs = adapter.pack_inputs_for(&build, model, projector).unwrap();
        let dir = plinth_engines::derived::derived_dir(lib, EngineId::Basalt, "pack", &inputs).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let pack = dir.join(basalt::PACK_NAME);
        let mut bytes = b"BASALTMF".to_vec();
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 52]);
        std::fs::write(&pack, bytes).unwrap();
        plinth_core::fingerprint::write_stamp_with(
            &dir,
            &inputs,
            &[pack],
            BTreeMap::from([(
                plinth_engines::convert::VERIFY_RULE_KEY.to_string(),
                basalt::verify_rule_id(),
            )]),
        )
        .unwrap();
    }

    const ID: &str = "local/approved/main/Model.gguf";

    fn approval(app: &App, lib: &Library, path: &Path, facts: &HardwareFacts) -> InputIdentity {
        let q = qeng::plan_blocking_for_model(
            app, lib.root(), EngineId::Basalt, path, Some(ID), facts, None, &NoProgress,
        ).unwrap_or_else(|u| panic!("{}", u.plain()));
        qeng::approved_inputs(&json!({"q4": q.json})).expect("approved input")
    }

    async fn choice_case(setting: MmprojSetting) {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (lib, path, _) = fixture(&t);
        let app = Arc::new(App::for_test(t.path()));
        let facts = engine_facts(&blackwell_profile());
        let auto = approval(&app, &lib, &path, &facts);
        let other = lib.root().join("models/local/other/main/mmproj-F16.gguf");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::fs::write(&other, gguf("clip", "projector B", "fixture.projector")).unwrap();
        ModelStore::new(&lib).set_mmproj(ID, setting).unwrap();
        let choice = plinth_engines::modelmeta::vision_choice(&lib, ID).unwrap();
        let model = ModelFiles::from_gguf(&path).unwrap();
        let selected = plinth_engines::vision::resolve(&path, choice.as_ref()).file;
        let approved = approval(&app, &lib, &path, &facts);
        assert_ne!(approved.id, auto.id);
        let pinned = qeng::plan_blocking(&app, lib.root(), EngineId::Basalt, &path, &facts, None, &NoProgress)
            .unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(qeng::approved_inputs(&json!({ "q4": pinned.json })).unwrap().id, approved.id);
        assert_eq!(approved.id, plinth_engines::qwen4::basalt_input_identity_now(&lib, &model, choice.as_ref()).id);
        // Only the explicitly chosen pack exists. Auto would ask for a different conversion.
        let adapter = BasaltAdapter::new(lib.clone());
        let build = adapter.installed().remove(0);
        let auto_inputs = adapter.pack_inputs_for(&build, &model, Some(&path.with_file_name("mmproj-F16.gguf"))).unwrap();
        let auto_dir = plinth_engines::derived::derived_dir(&lib, EngineId::Basalt, "pack", &auto_inputs).unwrap();
        std::fs::remove_file(auto_dir.join(basalt::PACK_NAME)).unwrap();
        write_pack(&lib, &model, selected.as_deref());
        let ready = qeng::ready_or_explain_for_model(&app, lib.root(), EngineId::Basalt, &path, Some(ID), &facts, None);
        let prepared = qeng::prepare_step_for_model(
            &app, lib.root(), EngineId::Basalt, &path, Some(ID), &facts, &approved, 0, &NoProgress,
        );
        eprintln!("choice={:?} ready={:?} prepared={prepared:?}", choice.as_ref().map(|v| matches!(v, MmprojChoice::Off)), ready.as_ref().err().map(|u| u.coded.code));
        assert!(matches!(prepared, Ok(false)) && ready.is_ok());
        assert!(!auto_dir.join(basalt::PACK_NAME).exists());
        let layer = Arc::new(Instances::build(&lib, None, Arc::new(NeverLauncher), t.path(), true).unwrap());
        let host = test_host(&layer).await;
        let report = test_start(&host, &layer, 1024).await.unwrap().unwrap();
        assert_eq!(report.options.mmproj, choice);
        assert_eq!(loopback_chat(host.gateway.addr().port(), &report.status.alias).await.0, 200);
        host.stop_adopted_for_switch(&host.adopted_run().unwrap()).await.unwrap();
        ModelStore::new(&lib).set_mmproj(ID, MmprojSetting::Auto).unwrap();
        let err = qeng::hold_to_approved_for_model(lib.root(), &path, EngineId::Basalt, Some(ID), Some(&approved)).unwrap_err();
        assert_eq!(err.coded.code, Code::PlanInputChanged);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_off_with_sibling() {
        choice_case(MmprojSetting::Off).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_selected_over_sibling() {
        choice_case(MmprojSetting::File { file: "local/other/main/mmproj-F16.gguf".into() }).await;
    }

    #[test]
    fn restart_requires_the_same_client_route_even_when_the_build_changes() {
        let name = "basalt-approved-session";
        let mut opts = LaunchOptions { alias: Some(name.into()), ..Default::default() };
        assert_eq!(restart_alias(&opts, Some(name)).unwrap(), name);
        assert!(restart_alias(&opts, None).is_err());
        opts.alias = Some("basalt-approved-renamed".into());
        assert!(restart_alias(&opts, Some(name)).is_err());
        opts.alias = None;
        assert!(restart_alias(&opts, Some(name)).is_err());
    }

    #[test]
    fn regression_auto_reapproval_after_unsampled_drift() {
        use std::io::{Seek, SeekFrom, Write};
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (lib, path, _) = fixture(&t);
        let app = Arc::new(App::for_test(t.path()));
        let facts = engine_facts(&blackwell_profile());
        let projector = path.with_file_name("mmproj-F16.gguf");
        let f = std::fs::OpenOptions::new().write(true).open(&projector).unwrap();
        f.set_len(1 << 20).unwrap();
        drop(f);
        let old_time = std::fs::metadata(&projector).unwrap().modified().unwrap();
        let old = approval(&app, &lib, &path, &facts);
        let mut f = std::fs::OpenOptions::new().write(true).open(&projector).unwrap();
        f.seek(SeekFrom::Start(128 << 10)).unwrap();
        f.write_all(&[42]).unwrap();
        f.set_modified(old_time).unwrap();
        drop(f);
        let check = |id| qeng::hold_to_approved_for_model(lib.root(), &path, EngineId::Basalt, Some(ID), Some(id));
        assert_eq!(check(&old).unwrap_err().coded.code, Code::PlanInputChanged);
        let cached = model_digest::known(&lib, &projector).unwrap();
        assert_ne!(cached, plinth_core::hash::sha256_file(&projector).unwrap().0);
        let fresh = approval(&app, &lib, &path, &facts);
        assert_ne!(fresh.id, old.id, "replanning returned the stale cached projector");
        check(&fresh).unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(check(&old).unwrap_err().coded.code, Code::PlanInputChanged);
        write_pack(&lib, &ModelFiles::from_gguf(&path).unwrap(), Some(&projector));
        assert!(!qeng::prepare_step_for_model(&app, lib.root(), EngineId::Basalt, &path, Some(ID), &facts, &fresh, 0, &NoProgress).unwrap());
    }

    async fn test_host(layer: &Instances) -> Arc<EngineHost> {
        let gw = Gateway::start(GatewayConfig {
            listen: "127.0.0.1:0".parse().unwrap(), ..Default::default()
        }).await.unwrap();
        let host = Arc::new(EngineHost::new(layer.library.clone(), gw));
        host.set_adopted_registry(Some(layer.registry.clone()));
        host
    }

    async fn test_start(host: &Arc<EngineHost>, layer: &Arc<Instances>, context: u32) -> Result<Option<RunReport>, UiErr> {
        let lib = &layer.library;
        let path = lib.root().join("models").join(ID);
        let model = ModelFiles::from_gguf(&path).unwrap();
        let mmproj = plinth_engines::modelmeta::vision_choice(lib, ID).unwrap();
        let opts = LaunchOptions { context: Some(context), mmproj, ..Default::default() };
        let approved = plinth_engines::qwen4::basalt_input_identity_now(lib, &model, opts.mmproj.as_ref());
        let _guard = host.operation().await;
        start(host, layer, Arc::new(BasaltAdapter::new(lib.clone())), &model, &opts, PresetId::Balanced,
            None, &engine_facts(&blackwell_profile()), lib.root(), ID, &approved, None, &|| false).await.map(|r| r.map(|v| v.0))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_foreign_owner_and_successor() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (lib, _, _) = fixture(&t);
        let layer = Arc::new(Instances::build(&lib, None, Arc::new(NeverLauncher), t.path(), true).unwrap());
        let owner = test_host(&layer).await;
        let other = test_host(&layer).await;
        let first = test_start(&owner, &layer, 1024).await.unwrap().unwrap();
        let ad = owner.adopted_run().unwrap();
        assert!(test_start(&owner, &layer, 1024).await.unwrap().is_none());
        assert_eq!(owner.adopted_run(), Some(ad.clone()));
        let denied = test_start(&other, &layer, 1024).await;
        let preserved = owner.adopted_run().as_ref() == Some(&ad) && pid_alive(first.status.pid.unwrap());
        eprintln!("foreign_denied={} owner_preserved={preserved}", denied.is_err());
        if denied.is_ok() {
            let _ = other.stop().await;
        }
        assert!(denied.is_err() && preserved);
        assert_eq!(loopback_chat(owner.gateway.addr().port(), &ad.alias).await.0, 200);
        // A fresh attachment of the same registry cannot inherit the previous epoch.
        owner.set_adopted_registry(None);
        owner.set_adopted_registry(Some(layer.registry.clone()));
        assert!(test_start(&owner, &layer, 1024).await.is_err());
        assert!(pid_alive(first.status.pid.unwrap()));
        owner.stop_adopted_for_switch(&ad).await.unwrap();
        test_start(&other, &layer, 1024).await.unwrap_or_else(|u| panic!("{}", u.plain()));
        let successor = other.adopted_run().unwrap();
        assert_eq!(successor.alias, ad.alias);
        assert_ne!(successor.runner_token(), ad.runner_token());
        assert!(retire_route(&layer, &ad.alias, ad.runner_token()).await.is_err());
        assert_eq!(other.adopted_run(), Some(successor.clone()));
        assert_eq!(loopback_chat(other.gateway.addr().port(), &ad.alias).await.0, 200);
        other.stop_adopted_for_switch(&successor).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn crash_retry_requires_the_original_attachment_and_finished_cleanup() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (lib, _, _) = fixture(&t);
        let layer = Arc::new(Instances::build(&lib, None, Arc::new(NeverLauncher), t.path(), true).unwrap());
        let owner = test_host(&layer).await;
        let first = test_start(&owner, &layer, 1024).await.unwrap().unwrap();
        let ad = owner.adopted_run().unwrap();
        let runner = layer.registry.runner_handle(&ad.alias).await.unwrap();
        let mut events = runner.subscribe();
        // The fixture exits outside the registry's normal stop path.
        let _ = reqwest::Client::builder().no_proxy().build().unwrap()
            .post(format!("http://127.0.0.1:{}/shutdown", first.status.port)).send().await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let plinth_engines::runner::RunnerEvent::Crashed { view } = events.recv().await.unwrap() {
                    assert!(view.pid.is_none() && !view.cleanup_stuck);
                    break;
                }
            }
            while owner.adopted_run().is_some() {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        let foreign = test_host(&layer).await;
        assert!(test_start(&foreign, &layer, 1024).await.is_err());
        test_start(&owner, &layer, 1024).await.unwrap().unwrap();
        let next = owner.adopted_run().unwrap();
        assert_ne!(ad.runner_token(), next.runner_token());
        assert!(owner.stop_adopted_for_switch(&ad).await.is_err());
        assert_eq!(loopback_chat(owner.gateway.addr().port(), &next.alias).await.0, 200);
        owner.stop_adopted_for_switch(&next).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn regression_persistent_conflict_preserves_resident() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (lib, _, _) = fixture(&t);
        let layer = Arc::new(Instances::build(&lib, None, Arc::new(NeverLauncher), t.path(), true).unwrap());
        let host = test_host(&layer).await;
        test_start(&host, &layer, 1024).await.unwrap_or_else(|u| panic!("{}", u.plain()));
        let ad = host.adopted_run().unwrap();
        let mut def = layer.registry.get(&ad.alias).await.unwrap().definition;
        host.stop_adopted_for_switch(&ad).await.unwrap();
        def.last_run = None;
        def.port = None;
        layer.registry.create(def).await.unwrap();
        let saved = layer.store.path(&ad.alias).unwrap();
        let before = std::fs::read(&saved).unwrap();
        let current = test_start(&host, &layer, 2048).await.unwrap().unwrap();
        let resident = host.adopted_run().unwrap();
        let refused = test_start(&host, &layer, 1024).await.err().expect("alias is taken");
        assert_eq!(refused.coded.code, Code::InstanceAliasConflict);
        assert_eq!(std::fs::read(saved).unwrap(), before);
        assert_eq!(host.adopted_run(), Some(resident.clone()));
        assert!(pid_alive(current.status.pid.unwrap()));
        assert_eq!(loopback_chat(host.gateway.addr().port(), &resident.alias).await.0, 200);
        host.stop_adopted_for_switch(&resident).await.unwrap();
    }

    async fn loopback_chat(port: u16, alias: &str) -> (u16, String) {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let r = client
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .json(&json!({"model": alias, "messages": [{"role": "user", "content": "hi"}], "max_tokens": 1}))
            .send()
            .await
            .expect("loopback chat answers");
        let status = r.status().as_u16();
        (status, r.text().await.unwrap_or_default())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn approved_start_refuses_pending_mtp_recovery_before_preparing() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (lib, model_path, _) = fixture(&t);
        let projector = model_path.with_file_name("mmproj-F16.gguf");
        let layer = Arc::new(Instances::build(&lib, None, Arc::new(NeverLauncher), t.path(), true).unwrap());
        let host = test_host(&layer).await;
        // The projector is part of the approved launch's locked input set; a pending
        // recovery journal there must stop the start before it can prepare or convert.
        let journal = plinth_engines::mtp::journal_path(&projector);
        std::fs::write(&journal, b"pending recovery").unwrap();
        let refused = test_start(&host, &layer, 1024).await
            .expect_err("a pending MTP recovery journal must refuse the approved start");
        assert_eq!(refused.coded.code, Code::Unsupported, "{}", refused.plain());
        assert!(refused.plain().contains("unfinished MTP upgrade"), "{}", refused.plain());
        assert!(host.adopted_run().is_none(), "no approved route was published");
        assert!(layer.registry.list().await.is_empty(), "no runner was registered");
        assert!(journal.is_file(), "the pending recovery input was left in place");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn approved_page_prepares_and_publishes_basalt_through_published_launch() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let (lib, model_path, _build_root) = fixture(&t);
        let projector = model_path.with_file_name("mmproj-F16.gguf");
        let profile = blackwell_profile();
        let facts = engine_facts(&profile);

        let app = Arc::new(App::for_test(t.path()));
        *app.ui.lock().unwrap() = json!({"notifications": false});
        *app.hw.lock().unwrap() = Some(Arc::new(profile.clone()));
        app.settings.lock().unwrap().active_library = Some(lib.root().to_path_buf());
        let data = t.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let layer = Arc::new(
            instances::Instances::build(&lib, None, Arc::new(NeverLauncher), &data, true).unwrap(),
        );
        let gw = Gateway::start(GatewayConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        })
        .await
        .unwrap();
        let host = Arc::new(EngineHost::new(lib.clone(), gw));
        host.set_adopted_registry(Some(layer.registry.clone()));
        *app.slot.lock().await = Slot::Host(host.clone());
        *app.instances.lock().unwrap() = Some(layer.clone());
        let handle = tauri::Builder::default()
            .any_thread()
            .manage(app.clone())
            .build(tauri::generate_context!())
            .expect("an isolated Tauri handle")
            .handle()
            .clone();

        let q = qeng::plan_blocking(
            &app,
            lib.root(),
            EngineId::Basalt,
            &model_path,
            &facts,
            None,
            &NoProgress,
        )
        .unwrap_or_else(|u| panic!("the desktop approval plan: {}", u.plain()));
        assert!(q.json["derived"].is_null(), "existing pack reused: {}", q.json);
        let approved = qeng::approved_inputs(&json!({ "q4": q.json.clone() }))
            .expect("the page carries an approvable identity");
        assert!(approved.approvable());

        let start = || {
            super::super::start_instance_approved(
                &app,
                &handle,
                "local/approved",
                "Model.gguf",
                "basalt",
                json!({"preset": "balanced", "devices": "cpu"}),
                None,
                Some(approved.clone()),
                None,
                Some("local/approved/main/Model.gguf"),
            )
        };
        start().await.unwrap_or_else(|u| panic!("the approved page starts Basalt: {}", u.plain()));
        let page = app.instance.lock().unwrap().clone();
        let adopted = host.adopted_run().expect("the host publishes the approved registry runner");
        let runner = layer.registry.runner_handle(&adopted.alias).await.expect("session runner");
        assert_eq!(adopted.runner_token(), runner.token());
        let (restart, captured) = workbench::Restart::capture(&app, &host).await
            .unwrap_or_else(|u| panic!("{}", u.plain())).expect("temporary Basalt update recovery");
        assert_eq!(captured.instance_id, page.instance_id);
        plinth_engines::active::write(&lib, EngineId::Basalt, "v0.8.0-cuda13", None, "fixture").unwrap();
        assert!(restart.preflight_update_build("v0.8.1").is_err());
        restart.preflight_update_build("v0.8.0").unwrap_or_else(|u| panic!("{}", u.plain()));
        assert_eq!(page.state, "running");
        assert_eq!(page.engine, "basalt");
        assert_eq!(page.alias, adopted.alias);
        assert_eq!(runner.view().pid, Some(page.pid));
        let port = runner.view().port.expect("runner port");
        let pid = runner.view().pid.expect("runner pid");
        assert!(layer.registry.get(&adopted.alias).await.is_some());
        assert!(!layer.store.exists(&adopted.alias), "the temporary approval route writes no schema-one definition");
        assert!(
            !lib.root()
                .join("launch-identities")
                .join(format!("{}.json", adopted.alias))
                .exists(),
            "a schema-two sidecar is not written for a session route"
        );

        let health = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
            .get(format!("http://127.0.0.1:{port}/health"))
            .send()
            .await
            .expect("loopback health answers");
        assert_eq!(health.status().as_u16(), 200);
        let (chat_status, chat_body) = loopback_chat(port, &page.alias).await;
        assert_eq!(chat_status, 200, "loopback chat: {chat_body}");
        assert!(chat_body.contains("answer from"), "loopback chat body: {chat_body}");
        let gw_port = host.gateway.addr().port();
        let (gw_status, gw_body) = loopback_chat(gw_port, &page.alias).await;
        assert_eq!(gw_status, 200, "host gateway loopback chat: {gw_body}");
        assert!(gw_body.contains("answer from"), "host gateway loopback body: {gw_body}");
        eprintln!(
            "BASALT_DESKTOP_LOOPBACK alias={} child_pid={} runner_port={} health=200 direct_chat={} gateway_chat={} temp_definition={} sidecar={}",
            page.alias,
            pid,
            port,
            chat_status,
            gw_status,
            layer.store.exists(&adopted.alias),
            lib.root().join("launch-identities").join(format!("{}.json", adopted.alias)).exists()
        );

        // A changed visual input after approval is refused before the running instance can be
        // replaced; the existing child, runner token, route and loopback answer stay untouched.
        let mut changed = gguf("clip", "projector B", "fixture.projector");
        let original = std::fs::read(&projector).unwrap();
        assert_eq!(changed.len(), original.len());
        changed[original.len() - 1] ^= 0x55;
        std::fs::write(&projector, &changed).unwrap();
        let err = start().await.expect_err("changed projector after approval must be refused");
        assert_eq!(err.coded.code, Code::PlanInputChanged, "{}", err.plain());
        assert_eq!(
            layer.registry.runner_handle(&adopted.alias).await.unwrap().token(),
            adopted.runner_token()
        );
        assert_eq!(runner.view().pid, Some(pid));
        assert!(runner.view().is_published());
        assert!(pid_alive(pid), "the existing Basalt stand-in stayed alive");
        assert_eq!(host.adopted_run(), Some(adopted.clone()));
        let health_after = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
            .get(format!("http://127.0.0.1:{port}/health"))
            .send()
            .await
            .expect("existing loopback health answers")
            .status()
            .as_u16();
        assert_eq!(health_after, 200);
        eprintln!(
            "BASALT_DESKTOP_DRIFT refused={} existing_pid={} existing_published={} loopback_after={} adopted_unchanged={}",
            Code::PlanInputChanged.as_str(),
            pid,
            runner.view().is_published(),
            health_after,
            host.adopted_run() == Some(adopted.clone())
        );

        let stopped = layer
            .registry
            .stop_generation(&adopted.alias, adopted.runner_token())
            .await
            .unwrap();
        assert!(
            stopped.error.is_none(),
            "the exact approved runner stops cleanly: {:?}",
            stopped.error
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while host.adopted_run().is_some() || pid_alive(pid) {
            assert!(std::time::Instant::now() < deadline, "the approved Basalt child did not stop");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let _ = host.stop().await;
    }
}
