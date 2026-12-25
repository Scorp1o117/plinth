//! Session-only, opt-in workbench routes. No inferred preset, persistent alias or auto-load.
use super::*;
use crate::real::instances::{self, AdoptionWatch, Instances};
use plinth_engines::{
    adapter::NoProgress,
    contract::{self, runner::ProcessProbeRunner},
    host::RunReport,
    inputs::ResolvedInputs,
    instances::{
        identity::{
            store::{HostWatch, PublishedLaunch},
            Artifacts, ContentProof, Definition, EffectiveLaunch, FileStamp, LaunchIdentity, Ple,
            Vision,
        },
        EngineRef, Instance as DefinitionV1, InstanceLaunch, LaunchParams, ModelRef,
    },
    llama_cpp::bridge::LlamaCppEngine,
    polystrata::bridge::{PolystrataEngine, workbench_context},
    supervisor::InstanceStatus,
    types::{ApprovedShard, InputIdentity, LaunchSpec, Preset},
};

mod polystrata;

#[derive(Clone)]
pub(super) enum Route {
    Llama(Arc<LlamaCppAdapter>),
    Polystrata(Arc<dyn EngineAdapter>, Option<InputIdentity>),
}

fn changed(detail: impl ToString) -> UiErr {
    UiErr::of(Coded::new(Code::InstanceInvalid).with("detail", detail.to_string()))
}

fn proof_stamp(
    proof: &mut ContentProof,
    prior: Option<&ContentProof>,
    logical: Option<String>,
    path: &Path,
) -> Result<FileStamp, UiErr> {
    let logical = logical.ok_or_else(|| changed("missing library row"))?;
    proof.reuse_capture(prior, &logical, path).map_err(changed)
}

#[derive(Clone)]
pub(super) struct Request<R = Route> {
    pub route: R,
    pub library: EngLibrary,
    pub id: String,
    pub model: ModelFiles,
    pub opts: LaunchOptions,
    pub preset: PresetId,
    pub profile: Option<String>,
    pub hw: HardwareFacts,
    pub shards: Option<Vec<ApprovedShard>>,
}

struct Plan {
    def: DefinitionV1,
    launch: InstanceLaunch,
    identity: LaunchIdentity,
    inputs: InputIdentity,
    effective: LaunchOptions,
    steps: Vec<String>,
    notes: Vec<String>,
}

impl Request {
    // Run on the blocking pool with both desktop operation guards held. Re-open the actual
    // resolved row and check the same locked shard approval used by the supervisor. `prior`
    // is this launch's content evidence from an earlier stage: each file is rechecked
    // against it instead of hashing the whole model again.
    fn prepare(&self, prior: Option<&ContentProof>) -> Result<Option<Plan>, UiErr> {
        let adapter: &dyn EngineAdapter = match &self.route {
            Route::Llama(a) => a.as_ref(),
            Route::Polystrata(a, _) => a.as_ref(),
        };
        let lib = &self.library;
        let map = |e| errors::from_engines(&e);
        let (model, inputs) =
            ResolvedInputs::open(self.model.first(), &self.opts, adapter.side_inputs()).map_err(map)?;
        if model.shards != self.model.shards || model.companions != self.model.companions {
            return Err(changed("the selected model files changed during preparation"));
        }
        let paths = inputs.lock_paths();
        let mut locks = plinth_engines::mtp::lock_paths(&paths).map_err(map)?;
        if let Some(reason) = plinth_engines::mtp::start_refusal_for(&paths) {
            return Err(map(plinth_engines::Error::Unsupported(reason)));
        }
        inputs.check(&model).map_err(changed)?;
        let mut opts = inputs.options(&self.opts);
        // The bridge needs a library-relative identity for every participating file.
        // Unsupported external layouts keep the checked supervisor path.
        let logical = |path: &Path| {
            path.strip_prefix(lib.root().join("models"))
                .ok()
                .and_then(Path::to_str)
                .map(|s| s.replace('\\', "/"))
                .or_else(|| plinth_engines::manage::model_id_of_file(lib, path))
        };
        if paths.iter().any(|p| logical(p).is_none()) {
            return Ok(None);
        }
        let mut proof = ContentProof::new();
        // Verify the approved shards once with their full SHA-256 and keep that exact file
        // version for the start/adoption rechecks; a fresh start captures its stamps here.
        if let Some(approved) = &self.shards {
            let logicals = model
                .shards
                .iter()
                .map(|p| logical(p).ok_or_else(|| changed("missing shard row")))
                .collect::<Result<Vec<_>, _>>()?;
            proof
                .verify_approved(prior, &model.shards, approved, &logicals)
                .map_err(|_| {
                    ui(
                        Code::PlanInputChanged,
                        &[("model", json!(model.name))],
                        &[errors::REPREPARE_RETRY],
                    )
                })?;
        }
        let mut shards = match &self.shards {
            Some(approved) => model
                .shards
                .iter()
                .zip(approved)
                .map(|(p, shard)| {
                    Ok(FileStamp {
                        path: logical(p).ok_or_else(|| changed("missing shard row"))?,
                        sha256: shard.sha256.to_ascii_lowercase(),
                        size_bytes: shard.size,
                    })
                })
                .collect::<Result<Vec<_>, UiErr>>()?,
            None => model
                .shards
                .iter()
                .map(|p| proof_stamp(&mut proof, prior, logical(p), p))
                .collect::<Result<Vec<_>, _>>()?,
        };
        let Some(first) = shards.first_mut() else {
            return Ok(None);
        };
        first.path = self.id.clone();
        let selected = ModelRef {
            sha256: Some(first.sha256.clone()),
            library_id: self.id.clone(),
            name: self.id.rsplit('/').next().unwrap_or_default().into(),
            size_bytes: shards.iter().map(|s| s.size_bytes).sum(),
            shards: shards.len() as u32,
        };
        let Ok(resolved) = plinth_engines::instances::resolve_model_identity(lib, &selected, &NoProgress) else {
            return Ok(None);
        };
        if !same_file::is_same_file(&resolved.path, model.first()).unwrap_or(false) {
            return Ok(None);
        }
        let vision = match (&self.opts.mmproj, inputs.projector()) {
            (None, path) => Vision::Auto(
                path.map(|p| proof_stamp(&mut proof, prior, logical(p), p))
                    .transpose()?,
            ),
            (Some(MmprojChoice::Off), None) => Vision::Off,
            (Some(MmprojChoice::File(want)), Some(path)) if want == path => {
                Vision::File(proof_stamp(&mut proof, prior, logical(path), path)?)
            }
            _ => return Ok(None),
        };
        let draft = inputs
            .draft()
            .map(|m| {
                m.parts()
                    .iter()
                    .map(|p| proof_stamp(&mut proof, prior, logical(&p.path), &p.path))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        let companions = model
            .companions
            .iter()
            .map(|p| proof_stamp(&mut proof, prior, logical(p), p))
            .collect::<Result<Vec<_>, _>>()?;
        let plan = adapter.plan_for_hardware(&model, &opts, &self.hw).map_err(map)?;
        let plan = adapter.resolve_inputs(plan, &NoProgress).map_err(map)?;
        let mut prepared = match &self.route {
            Route::Llama(_) => {
                if plan.derived.is_some() || plan.extra_disk_bytes != 0 {
                    return Ok(None);
                }
                adapter.prepare(&plan, &NoProgress).map_err(map)?
            }
            Route::Polystrata(_, approved) => {
                if let Some(approved) = approved {
                    plinth_engines::qwen4::check_against_approved(approved, &plan).map_err(map)?;
                }
                // Even a restart following an update must not run the tokenizer converter.
                adapter.prepared_readonly(&plan).map_err(map)?
            }
        };
        if prepared.artifacts.get("mmproj").map(PathBuf::as_path) != inputs.projector() {
            return Err(changed("the prepared projector changed"));
        }
        inputs.check(&model).map_err(changed)?;
        let build = EngineRef::from_build(&prepared.build, lib);
        if !prepared.build.root.starts_with(lib.root()) {
            return Ok(None);
        }
        opts = prepared.options.clone();
        opts.build = Some(prepared.build.build.clone());
        let mut identity = LaunchIdentity {
            build: build.clone(),
            effective: EffectiveLaunch::from_options(self.profile.clone(), self.preset, &opts),
            vision_override: self.opts.mmproj.is_some(),
            vision,
            shards,
            companions,
            draft,
            tokenizer: vec![],
            ple: Ple::Auto(None),
            ple_override: false,
            artifacts: Artifacts::Direct,
        };
        let hash = |v: Value| plinth_core::hash::sha256_bytes(&serde_json::to_vec(&v).expect("identity"));
        let warnings = inputs.warnings().to_vec();
        let (inputs, engine): (_, Arc<dyn contract::Engine>) = match &self.route {
            Route::Llama(a) => {
                // This direct launch has no conversion approval.
                let inputs = InputIdentity {
                    id: hash(json!([identity.shards, identity.companions, identity.vision, identity.draft])),
                    hashed: true,
                };
                (inputs, Arc::new(LlamaCppEngine::for_workbench(
                    a.clone(), &prepared.build, Arc::new(ProcessProbeRunner::new()),
                )))
            }
            Route::Polystrata(a, _) => {
                let inputs = plan.input_identity.clone().filter(InputIdentity::approvable)
                    .ok_or_else(|| changed("missing verified PolyStrata input identity"))?;
                polystrata::bind(
                    lib.root(),
                    &mut prepared,
                    &mut identity,
                    &mut locks,
                    prior,
                    &mut proof,
                )?;
                (inputs, Arc::new(PolystrataEngine::for_workbench(a.clone(), &prepared.build)))
            }
        };
        let alias = format!("workbench-{}", &hash(json!(identity))[..20]);
        opts.alias.get_or_insert_with(|| alias.clone());
        identity.effective.alias = opts.alias.clone();
        let def = DefinitionV1::new(
            &alias,
            self.opts.alias.clone(),
            build,
            selected,
            LaunchParams {
                preset: self.preset,
                profile: self.profile.clone(),
                devices: opts.tuning.devices.clone().unwrap_or_default().to_string(),
                context: opts.context,
                gpu_layers: opts.gpu_layers,
                n_cpu_moe: opts.n_cpu_moe,
                embedding: opts.embedding,
                extra_args: opts.extra_args.clone(),
                ..Default::default()
            },
        );
        if Definition::record(def.clone(), identity.clone(), &inputs, &inputs).is_err() {
            return Ok(None);
        }
        // Resolve before either replacement can stop a resident. A referenced
        // import may have a local build record but an external executable.
        engine.manifest().resolve(lib.root()).map_err(|e| changed(e.message))?;
        let mut launch_opts = opts.clone();
        // The adapter launches the frozen artifact; preserve Auto(None/Some) vs explicit
        // Off/File in the contract as well as the effective File/Off in the page.
        launch_opts.mmproj = self.opts.mmproj.clone();
        let launch = InstanceLaunch {
            engine,
            prepared: contract::Prepared {
                build: contract::EngineBuild::of(&prepared.build),
                model: contract::ModelRef::of_model_files(&prepared.model, contract::ModelFormat::Gguf),
                options: launch_opts,
                artifacts: prepared.artifacts,
                fingerprint: prepared.fingerprint,
            },
            preset: adapter
                .presets()
                .into_iter()
                .find(|p| p.id == self.preset)
                .unwrap_or(Preset {
                    id: self.preset,
                    label: self.preset.as_str().into(),
                    summary: String::new(),
                }),
            hw: self.hw.clone(),
            locks,
            ready_timeout: Some(StartOptions::configured().ready_timeout),
            poll_interval: None,
            content: Some(proof),
        };
        if adapter.id() == EngineId::Polystrata {
            // Validate the recorded interpreter and control command before relinquishing a
            // resident. No process or port is acquired here. The runner validates again.
            let port = prepared.port;
            let spec = launch.engine.launch(&launch.prepared, &launch.preset, &launch.hw, port)
                .map_err(|e| changed(e.to_string()))?;
            spec.validate(&launch.prepared.build.build_dir, port).map_err(|e| changed(e.message))?;
        }
        let mut notes = plan.warnings;
        notes.extend(warnings);
        Ok(Some(Plan {
            def,
            launch,
            identity,
            inputs,
            effective: opts,
            steps: plan.steps,
            notes,
        }))
    }

    async fn resolve(&self) -> Result<Option<Plan>, UiErr> {
        self.resolve_with(None).await
    }

    async fn resolve_rechecking(&self, proof: &ContentProof) -> Result<Option<Plan>, UiErr> {
        self.resolve_with(Some(proof)).await
    }

    async fn resolve_with(&self, prior: Option<&ContentProof>) -> Result<Option<Plan>, UiErr> {
        let req = self.clone();
        let prior = prior.cloned();
        #[cfg(test)]
        let lock_dir = plinth_runtime::filelock::lock_directory();
        tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            if let Some(dir) = lock_dir {
                plinth_runtime::filelock::test_hooks::use_lock_dir_on_this_thread(dir);
            }
            req.prepare(prior.as_ref())
        })
        .await
        .map_err(changed)?
    }
}

/// Never serialized. Keep the user's original Auto/Off/File choice, approved
/// shards and effective overrides, without retaining any runner or file locks.
#[derive(Clone)]
pub(in crate::real) struct Restart {
    ad: AdoptedRun,
    req: RestartRequest,
    inputs: InputIdentity,
    identity: LaunchIdentity,
}

#[derive(Clone)]
enum RestartRequest {
    Workbench(Request),
    Basalt(Request<Arc<dyn EngineAdapter>>),
}

impl Restart {
    pub(super) fn basalt(
        ad: AdoptedRun, req: Request<Arc<dyn EngineAdapter>>, inputs: InputIdentity, identity: LaunchIdentity,
    ) -> Self {
        Self { ad, req: RestartRequest::Basalt(req), inputs, identity }
    }

    /// Re-plan the approved route against the build the update just made active, without
    /// converting, starting or stopping anything. The caller runs this under the host operation
    /// lock before the adopted runner is stopped. A missing or stale artifact refuses the switch
    /// and leaves the running publication untouched.
    pub(in crate::real) fn preflight_update_build(&self, expected_to: &str) -> Result<(), UiErr> {
        let req = match &self.req {
            RestartRequest::Basalt(req) => return basalt_approved::preflight(req, &self.inputs, expected_to),
            RestartRequest::Workbench(req) => req,
        };
        let Route::Polystrata(adapter, approved) = &req.route else { return Ok(()); };
        let map = |e| errors::from_engines(&e);
        let (model, inputs) = ResolvedInputs::open(req.model.first(), &req.opts, adapter.side_inputs()).map_err(map)?;
        if model.shards != req.model.shards || model.companions != req.model.companions {
            return Err(changed("the selected model files changed during preparation"));
        }
        let paths = inputs.lock_paths();
        let _locks = plinth_engines::mtp::lock_paths(&paths).map_err(map)?;
        if let Some(reason) = plinth_engines::mtp::start_refusal_for(&paths) {
            return Err(map(plinth_engines::Error::Unsupported(reason)));
        }
        inputs.check(&model).map_err(changed)?;
        let mut opts = inputs.options(&req.opts);
        opts.build = None;
        let plan = adapter.plan_for_hardware(&model, &opts, &req.hw).map_err(map)?;
        if plan.build.build.version != expected_to || !plan.build.root.starts_with(req.library.root()) {
            return Err(changed(format!("the active PolyStrata build {} does not match the update target {expected_to}", plan.build.build.version)));
        }
        if let Some(approved) = approved {
            plinth_engines::qwen4::check_against_approved(approved, &plan).map_err(map)?;
        }
        if !plan.input_identity.as_ref().is_some_and(plinth_engines::types::InputIdentity::approvable) {
            return Err(map(plinth_engines::Error::Unsupported("the updated build's model inputs have not been verified; start it explicitly from Prepare".into())));
        }
        adapter.prepared_readonly(&plan).map_err(map)?;
        Ok(())
    }

    pub(in crate::real) async fn capture(
        app: &Arc<App>, host: &EngineHost,
    ) -> Result<Option<(Self, Instance)>, UiErr> {
        let Some(ad) = host.adopted_run() else { return Ok(None) };
        let Ok(layer) = instances::layer(app) else { return Ok(None) };
        if !layer.registry.is_workbench(&ad.alias).await {
            return Ok(None);
        }
        let restart = layer.workbench.lock().unwrap().clone().filter(|r| r.ad == ad)
            .ok_or_else(|| changed("workbench restart ownership changed"))?;
        let page = app.instance.lock().unwrap().clone();
        if let RestartRequest::Basalt(req) = &restart.req {
            if page.alias != ad.alias || req.opts.alias.as_ref() != Some(&ad.alias)
                || restart.identity.effective.alias.as_ref() != Some(&ad.alias)
            {
                return Err(changed("the approved Basalt route changed before the update"));
            }
        }
        if page.instance_id != adopted_page_token(&ad) || host.adopted_run().as_ref() != Some(&ad) {
            return Err(UiErr::of(Coded::new(Code::SwitchBusy)));
        }
        Ok(Some((restart, page)))
    }

    fn stopped_by_user(&self, app: &App) -> bool {
        let original = adopted_page_token(&self.ad);
        let status = app.eng_update.lock().unwrap();
        status.stop_requested.as_ref() == Some(&original) && status.staging_instance.as_ref() == Some(&original)
    }

    /// Only a verified replacement can reach the final user-requested stop.
    pub(in crate::real) async fn resume(
        &self, app: &Arc<App>, handle: &AppHandle, host: &Arc<EngineHost>, page: Instance,
        build: Option<BuildRef>,
    ) -> Result<Resume, UiErr> {
        self.resume_checked(app, handle, host, page, build, None).await
    }

    pub(in crate::real) async fn resume_checked(
        &self, app: &Arc<App>, handle: &AppHandle, host: &Arc<EngineHost>, mut page: Instance,
        build: Option<BuildRef>, expected: Option<&plinth_engines::active::ActivePointer>,
    ) -> Result<Resume, UiErr> {
        let _gate = app.switch_gate.lock().await;
        let _op = host.operation().await;
        let _library = app.library_switch.lock().await;
        let original = adopted_page_token(&self.ad);
        let page_build = build.clone();
        if self.stopped_by_user(app) {
            return Ok(Resume::Stopped);
        }
        let layer = instances::layer(app)?;
        let library = match &self.req {
            RestartRequest::Workbench(req) => &req.library,
            RestartRequest::Basalt(req) => &req.library,
        };
        if host.running().is_some() || host.supervisor.status().await.is_some()
            || !same_host_root(&app.library_root().await, library.root())
            || !app.slot.try_lock().is_ok_and(|slot| matches!(&*slot, Slot::Host(h) if Arc::ptr_eq(h, host)))
            || !layer.workbench.lock().unwrap().as_ref().is_some_and(|s| s.ad == self.ad)
        {
            return Err(UiErr::of(Coded::new(Code::SwitchBusy)));
        }
        // Stop is a launch veto. Preserve a genuine launch failure for rollback.
        let started = match &self.req {
            RestartRequest::Workbench(req) => {
                let mut req = req.clone();
                req.opts.build = build;
                req.hw = host.hardware_after_stop(&req.hw);
                start(app, req, host, layer, Some(self), || Ok(true)).await
            }
            RestartRequest::Basalt(req) => {
                // Recheck after the operation and library gates and again at both
                // reservation boundaries. No pointer lock is held during launch.
                let expected = expected.ok_or_else(|| changed("missing Basalt restart selection"))?;
                let changed_selection = || plinth_engines::active::read(&req.library, EngineId::Basalt).as_ref() != Some(expected);
                if changed_selection() {
                    return Err(changed("the active Basalt selection changed before restart"));
                }
                basalt_approved::resume(req, host, &layer, build, &self.inputs, &self.identity, expected,
                    || self.stopped_by_user(app) || changed_selection()).await
            }
        };
        #[cfg(test)]
        if started.is_err() {
            app.cross_test_gate("workbench.resume_failed").await;
        }
        let started = started?;
        if started.is_none() && self.stopped_by_user(app) {
            return Ok(Resume::Stopped);
        }
        let Some(Outcome::Started(report, watch, restart)) = started else {
            return Err(changed("could not restore the approved workbench launch"));
        };
        page.instance_id = adopted_page_token(&restart.ad);
        page.pid = report.status.pid.unwrap_or_default();
        // Auto can choose a different context on the replacement build.
        if report.spec.engine == EngineId::Polystrata {
            page.ctx = workbench_context(&report.spec.files).unwrap_or_default();
        } else if let Some(ctx) = arg_after(&report.spec.args, "-c").and_then(|v| v.parse().ok()) {
            page.ctx = ctx;
        }
        page.alias = report.spec.endpoint.alias.clone();
        page.mmproj = report.options.mmproj.clone();
        page.started_ms = now_ms();
        page.vram_mb = 0;
        page.ram_mb = proc_mem_mb(page.pid);
        page.build = report.options.build.clone().or(page_build).or_else(|| page.build.clone());
        page.runtime_warning = crate::real::runtime_warning::for_running(
            library.root(),
            report.spec.engine,
            page.build.as_ref(),
            &report.options,
            &report.spec.args,
            Some(&report.status.run_dir),
        );
        // Serialize Stop with the page handoff. A queued Stop sees a stopping
        // page for the verified runner, never a new serving page.
        let cancelled = {
            let _page = app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
            let status = app.eng_update.lock().unwrap();
            let cancelled = status.stop_requested.as_ref() == Some(&original) && status.staging_instance.as_ref() == Some(&original);
            if cancelled {
                page.state = "stopping";
                page.message = Some(Coded::new(Code::InstStopping));
            }
            *app.instance.lock().unwrap() = page;
            *app.launch_spec.lock().unwrap() = Some(report.spec.command_line());
            *app.run_dir.lock().unwrap() = Some(report.status.run_dir);
            cancelled
        };
        // Once ready, keep the exact owner and exit watch through cleanup. If Stop
        // fails the page can retry this generation without re-publishing its route.
        let ad = restart.ad.clone();
        watch_page(app, handle, host, watch, restart).await?;
        if cancelled {
            return Ok(match stop_adopted_under_operation(app, Some(handle), host, ad).await {
                Ok(()) => Resume::Stopped,
                Err(err) => Resume::StopFailed(err),
            });
        }
        Ok(Resume::Started)
    }
}

#[derive(Debug)]
pub(in crate::real) enum Resume {
    Started,
    Stopped,
    StopFailed(UiErr),
}

pub(super) async fn watch_page(
    app: &Arc<App>, handle: &AppHandle, host: &EngineHost, watch: AdoptionWatch, restart: Restart,
) -> Result<(), UiErr> {
    let layer = instances::layer(app)?;
    let ad = &restart.ad;
    let token = adopted_page_token(ad);
    spawn_adopted_page_watch(app.clone(), handle.clone(), token.clone(), ad.runner_generation,
        watch.runner.clone(), watch.page_events);
    let (view, actual) = watch.runner.view_with_token();
    if !view.is_published() || actual != ad.runner_token() || host.adopted_run().as_ref() != Some(ad) {
        host.clear_adopted_generation(ad.generation, plinth_engines::host::Ended::Replaced);
        adopted_page_exit(app, handle, &token, &plinth_engines::host::Ended::Replaced);
        // An exited candidate can still own the model alias needed for rollback.
        // Finish cleanup only for this token, preserving any replacement or stuck tree.
        if actual == ad.runner_token() && !view.is_published() {
            instances::stop_generation_reported(&layer, &ad.alias, actual).await?;
        }
        return Err(UiErr::of(Coded::new(Code::InstanceFailed).with("alias", ad.alias.clone()).with("detail", "runner changed during publication")));
    }
    // Both callers still hold the host operation and library guards. Until this
    // publication succeeds, update recovery must be able to resume the old launch.
    *layer.workbench.lock().unwrap() = Some(restart);
    Ok(())
}

pub(super) enum Outcome {
    Current,
    Started(RunReport, AdoptionWatch, Restart),
}

pub(super) async fn start(
    app: &Arc<App>,
    req: Request,
    host: &Arc<EngineHost>,
    layer: Arc<Instances>,
    previous: Option<&Restart>,
    current_options: impl Fn() -> Result<bool, UiErr>,
) -> Result<Option<Outcome>, UiErr> {
    if !Arc::ptr_eq(&instances::layer(app)?, &layer) {
        return Err(changed("the instance host changed"));
    }
    let mut expected = host.running().map(|r| r.generation);
    let Some(mut plan) = req.resolve().await? else {
        return Ok(None);
    };
    #[cfg(test)]
    app.cross_test_gate("workbench.after_initial_resolve").await;
    if let Some(prior) = previous {
        let old = &prior.identity;
        let new = &plan.identity;
        if !prior.inputs.same_inputs(&plan.inputs)
            || (new.build.id == EngineId::Polystrata && (
                old.shards != new.shards || old.companions != new.companions || old.vision != new.vision
                || (old.build == new.build && old.artifacts != new.artifacts)
            ))
        {
            return Err(changed("the inputs of the updated model changed"));
        }
    }
    if !current_options()? {
        return Err(changed("launch settings changed during preparation"));
    }
    host.check_workbench_switch().await.map_err(|e| errors::from_engines(&e))?;
    let alias = plan.def.alias.clone();
    let registry = &layer.registry;
    let Some(owner) = layer.lock.as_ref() else {
        return Ok(None);
    };
    // A stopped or crashed temporary route has no persistent definition to restart.
    // Re-register from this new selection only after its old tree is gone.
    if registry.is_workbench(&alias).await {
        if let Some(runner) = registry.runner_handle(&alias).await {
            if !runner.is_published() {
                registry.retire_workbench(&alias, runner.token()).await;
            }
        }
    }
    let existing = registry.get(&alias).await;
    if previous.is_some() && existing.is_some() {
        return Err(UiErr::of(Coded::new(Code::SwitchBusy)));
    }
    if existing.is_some() && !registry.is_workbench(&alias).await {
        return Ok(None);
    }
    if host.supervisor.status().await.is_some()
        || (existing.is_none() && plan.def.model_alias.is_some() && host.adopted_run().is_some())
    {
        let store = layer.store.clone();
        plan = tokio::task::spawn_blocking(move || {
            PublishedLaunch::check_workbench(&store, &plan.def, &plan.launch, &plan.identity)?;
            Ok::<_, String>(plan)
        }).await.map_err(changed)?.map_err(changed)?;
        if !current_options()? || host.running().map(|r| r.generation) != expected {
            return Err(changed("resident or launch settings changed before switch"));
        }
        if let Some(ad) = host.adopted_run() {
            if registry.replaces_workbench(owner, &ad, &plan.def).await {
                if expected != Some(ad.generation) || !current_options()? {
                    return Err(changed("workbench owner or settings changed"));
                }
                host.stop_adopted_for_switch(&ad).await.map_err(|e| errors::from_engines(&e))?;
                expected = None;
                plan.launch.hw = host.hardware_after_stop(&req.hw);
            }
        }
    }
    let registration = if existing.is_none() {
        Some(
            registry
                .register_workbench(owner, plan.def.clone())
                .await
                .map_err(|e| UiErr::of(e.coded()))?,
        )
    } else {
        None
    };
    // Resolve and reserve the successor before relinquishing a supervised resident.
    // A refusal must leave its publication intact, including a failed tree cleanup.
    if host.supervisor.status().await.is_some() {
        if let Err(e) = host.stop_supervised_for_workbench(expected).await {
            if let Some(token) = registration {
                registry.retire_workbench(&alias, token).await;
            }
            return Err(errors::from_engines(&e));
        }
        expected = None;
        plan.launch.hw = host.hardware_after_stop(&req.hw);
    }
    let watch = instances::subscribe_adoption(&layer, &alias)
        .await
        .ok_or_else(|| changed("workbench route disappeared"))?;
    let approved = plan.inputs.clone();
    let launch_content = plan.launch.content.clone();
    enum Start {
        Observe(Plan),
        Published(PublishedLaunch),
    }
    let (launch, token) = if let Some(registered) = registration {
        #[cfg(test)]
        app.cross_test_gate("workbench.registered").await;
        if previous.is_some_and(|plan| plan.stopped_by_user(app)) {
            registry.retire_workbench(&alias, registered).await;
            return Ok(None);
        }
        let receipt = match PublishedLaunch::start_workbench(
            registry,
            registered,
            &plan.def,
            plan.launch,
            plan.identity,
            &approved,
            &plan.inputs,
        )
        .await
        {
            Ok(receipt) => receipt,
            Err(e) => {
                registry.retire_workbench(&alias, registered).await;
                return Err(UiErr::of(e.coded()));
            }
        };
        let token = receipt.token().ok_or_else(|| changed("published runner disappeared"))?;
        (Start::Published(receipt), token)
    } else {
        (Start::Observe(plan), watch.runner.token())
    };
    #[cfg(test)]
    app.cross_test_gate("workbench.after_start_checked").await;
    let result = async {
        let fresh = match launch {
            Start::Observe(plan) => plan,
            Start::Published(receipt) => {
                let fresh = match launch_content.as_ref() {
                    Some(proof) => req.resolve_rechecking(proof).await?,
                    None => req.resolve().await?,
                }
                .ok_or_else(|| changed("the launched inputs changed"))?;
                #[cfg(test)]
                app.cross_test_gate("workbench.after_post_resolve").await;
                if !current_options()? {
                    return Err(changed("launch settings changed during start"));
                }
                let identity = fresh.identity.clone();
                let inputs = fresh.inputs.clone();
                tokio::task::spawn_blocking(move || receipt.save(&identity, &inputs))
                    .await
                    .map_err(changed)?
                    .map_err(changed)?;
                fresh
            }
        };
        // A management stop can enter cleanup while a different route warms up.
        // Never replace the host publication over that still-owned process.
        host.check_workbench_switch().await.map_err(|e| errors::from_engines(&e))?;
        let spec = registry
            .published_spec(&alias, token)
            .await
            .ok_or_else(|| changed("the published command changed"))?;
        let (view, actual) = watch.runner.view_with_token();
        if actual != token
            || !view.is_published()
            || !current_options()?
            || !Arc::ptr_eq(&instances::layer(app)?, &layer)
        {
            return Err(changed("workbench runner or launch settings changed"));
        }
        let port = view.port.ok_or_else(|| changed("missing runner port"))?;
        let run_dir = view.run_dir.ok_or_else(|| changed("missing run directory"))?;
        let observe = layer.clone();
        let target = alias.clone();
        let host = host.clone();
        let inputs = approved.clone();
        let (ad, fresh) = tokio::task::spawn_blocking(move || {
            let proof = HostWatch::begin(&observe.registry, observe.lock.as_ref()?, &target)?;
            let ad = proof.observe()?.adopt_workbench(
                &host,
                expected,
                token,
                &fresh.launch,
                &fresh.identity,
                &approved,
                &fresh.inputs,
            )?;
            Some((ad, fresh))
        })
        .await
        .map_err(changed)?
        .ok_or_else(|| changed("could not verify this live workbench launch"))?;
        #[cfg(test)]
        app.cross_test_gate("workbench.after_adopt").await;
        if Some(ad.generation) == expected {
            return Ok(Outcome::Current);
        }
        let status = InstanceStatus {
            id: adopted_page_token(&ad),
            engine: fresh.identity.build.id,
            alias: alias.clone(),
            port,
            pid: view.pid,
            run_dir,
            started_at: view.started_at.unwrap_or_default(),
            state: InstanceState::Ready,
        };
        let spec = LaunchSpec {
            engine: fresh.identity.build.id,
            command: spec.executable,
            args: spec.args,
            env: spec.env,
            cwd: spec.cwd,
            endpoint: spec.endpoint,
            files: spec.files,
        };
        let report = RunReport {
            status,
            spec,
            explanation_steps: fresh.steps,
            notes: fresh.notes,
            native_messages: false,
            options: fresh.effective,
        };
        Ok(Outcome::Started(report, watch, Restart { ad, req: RestartRequest::Workbench(req), inputs, identity: fresh.identity }))
    }
    .await;
    if result.is_err() && existing.is_none() {
        instances::stop_generation_reported(&layer, &alias, token).await?;
    }
    result.map(Some)
}
