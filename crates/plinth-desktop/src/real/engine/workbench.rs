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
            Artifacts, Definition, EffectiveLaunch, FileStamp, LaunchIdentity, Ple, Vision,
        },
        EngineRef, Instance as DefinitionV1, InstanceLaunch, LaunchParams, ModelRef,
    },
    llama_cpp::bridge::{self, LlamaCppEngine},
    supervisor::InstanceStatus,
    types::{ApprovedShard, InputIdentity, LaunchSpec, Preset},
};

fn changed(detail: impl ToString) -> UiErr {
    UiErr::of(Coded::new(Code::InstanceInvalid).with("detail", detail.to_string()))
}

#[derive(Clone)]
pub(super) struct Request {
    pub adapter: Arc<dyn EngineAdapter>,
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
    // resolved row and check the same locked shard approval used by the supervisor.
    fn prepare(&self) -> Result<Option<Plan>, UiErr> {
        let adapter = &self.adapter;
        let lib = &self.library;
        let map = |e| errors::from_engines(&e);
        let (model, inputs) =
            ResolvedInputs::open(self.model.first(), &self.opts, adapter.side_inputs()).map_err(map)?;
        if model.shards != self.model.shards || model.companions != self.model.companions {
            return Err(changed("the selected model files changed during preparation"));
        }
        let paths = inputs.lock_paths();
        let locks = plinth_engines::mtp::lock_paths(&paths).map_err(map)?;
        if let Some(reason) = plinth_engines::mtp::start_refusal_for(&paths) {
            return Err(map(plinth_engines::Error::Unsupported(reason)));
        }
        inputs.check(&model).map_err(changed)?;
        if let Some(shards) = &self.shards {
            plinth_engines::host::check_approved_shards(&model, shards).map_err(|_| {
                ui(
                    Code::PlanInputChanged,
                    &[("model", json!(model.name))],
                    &[errors::REPREPARE_RETRY],
                )
            })?;
        }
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
        let stamp = |p: &Path| {
            FileStamp::capture(&logical(p).ok_or_else(|| changed("missing library row"))?, p).map_err(changed)
        };
        // Retain the digests just verified under the start locks. The publication
        // must match those approved bytes, even if a file changes during prepare.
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
            None => model.shards.iter().map(|p| stamp(p)).collect::<Result<Vec<_>, _>>()?,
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
            (None, path) => Vision::Auto(path.map(stamp).transpose()?),
            (Some(MmprojChoice::Off), None) => Vision::Off,
            (Some(MmprojChoice::File(want)), Some(path)) if want == path => Vision::File(stamp(path)?),
            _ => return Ok(None),
        };
        let draft = inputs
            .draft()
            .map(|m| m.parts().iter().map(|p| stamp(&p.path)).collect::<Result<Vec<_>, _>>())
            .transpose()?
            .unwrap_or_default();
        let companions = model
            .companions
            .iter()
            .map(|p| stamp(p))
            .collect::<Result<Vec<_>, _>>()?;
        let plan = adapter.plan_for_hardware(&model, &opts, &self.hw).map_err(map)?;
        let plan = adapter.resolve_inputs(plan, &NoProgress).map_err(map)?;
        if plan.derived.is_some() || plan.extra_disk_bytes != 0 {
            return Ok(None);
        }
        let prepared = adapter.prepare(&plan, &NoProgress).map_err(map)?;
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
        // Llama.cpp has no conversion approval. Content binds this explicit direct start;
        // an opaque conversion approval must never be manufactured from it.
        let hash = |v: Value| plinth_core::hash::sha256_bytes(&serde_json::to_vec(&v).expect("identity"));
        let warnings = inputs.warnings().to_vec();
        let inputs = InputIdentity {
            id: hash(json!([
                identity.shards,
                identity.companions,
                identity.vision,
                identity.draft
            ])),
            hashed: true,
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
        let engine = LlamaCppEngine::for_build_shared(
            adapter.clone(),
            &prepared.build,
            Some(Arc::new(ProcessProbeRunner::new())),
        );
        let mut launch_opts = opts.clone();
        // The adapter launches the frozen artifact; preserve Auto(None/Some) vs explicit
        // Off/File in the contract as well as the effective File/Off in the page.
        launch_opts.mmproj = self.opts.mmproj.clone();
        let launch = InstanceLaunch {
            engine: Arc::new(engine),
            prepared: contract::Prepared {
                build: contract::EngineBuild::of(&prepared.build),
                model: bridge::model_ref(&prepared.model),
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
        };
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
        let req = self.clone();
        #[cfg(test)]
        let lock_dir = plinth_runtime::filelock::lock_directory();
        tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            if let Some(dir) = lock_dir {
                plinth_runtime::filelock::test_hooks::use_lock_dir_on_this_thread(dir);
            }
            req.prepare()
        })
        .await
        .map_err(changed)?
    }
}

pub(super) enum Outcome {
    Current,
    Started(RunReport, AdoptionWatch, AdoptedRun),
}

pub(super) async fn start(
    app: &Arc<App>,
    req: Request,
    host: &Arc<EngineHost>,
    layer: Arc<Instances>,
    current_options: impl Fn() -> Result<bool, UiErr>,
) -> Result<Option<Outcome>, UiErr> {
    if !Arc::ptr_eq(&instances::layer(app)?, &layer) {
        return Err(changed("the instance host changed"));
    }
    let mut expected = host.running().map(|r| r.generation);
    let Some(mut plan) = req.resolve().await? else {
        return Ok(None);
    };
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
    if existing.is_some() && !registry.is_workbench(&alias).await {
        return Ok(None);
    }
    if existing.is_none() && (host.supervisor.status().await.is_some() ||
        (plan.def.model_alias.is_some() && host.adopted_run().is_some()))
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
    enum Start {
        Observe(Plan),
        Published(PublishedLaunch),
    }
    let (launch, token) = if let Some(registered) = registration {
        #[cfg(test)]
        app.cross_test_gate("workbench.registered").await;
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
    let result = async {
        let fresh = match launch {
            Start::Observe(plan) => plan,
            Start::Published(receipt) => {
                let fresh = req
                    .resolve()
                    .await?
                    .ok_or_else(|| changed("the launched inputs changed"))?;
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
        if Some(ad.generation) == expected {
            return Ok(Outcome::Current);
        }
        let status = InstanceStatus {
            id: adopted_page_token(&ad),
            engine: EngineId::LlamaCpp,
            alias: alias.clone(),
            port,
            pid: view.pid,
            run_dir,
            started_at: view.started_at.unwrap_or_default(),
            state: InstanceState::Ready,
        };
        let spec = LaunchSpec {
            engine: EngineId::LlamaCpp,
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
        Ok(Outcome::Started(report, watch, ad))
    }
    .await;
    if result.is_err() && existing.is_none() {
        instances::stop_generation_reported(&layer, &alias, token).await?;
    }
    result.map(Some)
}
