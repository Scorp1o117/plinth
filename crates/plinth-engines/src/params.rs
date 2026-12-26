//! The launch-parameter catalog (issue #219): the typed, grouped options the editor draws, and which engine
//! really has each one.
//!
//! The source of truth is not this file's wording but the engines themselves: every `key` names a field of
//! [`crate::launchfile::LaunchFile`], every engine claim matches what the adapter reads and what
//! [`Tuning::supported`](crate::types::Tuning::supported) says. A field an engine has no option for is returned
//! with `supported: false` and `why: "engine_has_no_option"`, never silently dropped and never invented: the
//! editor shows it disabled with the reason, and `extra_args` stays the fallback for anything the catalog does
//! not cover.
//!
//! Only llama.cpp has a complete catalog in 0.1.9 because only its options are proven one by one
//! (`plinth-engines/src/llama_cpp`, the PEC/known-options work). Strata, PolyStrata and Basalt get the verified
//! common options (context, the launch's own cards, alias, extra args) plus the tuning fields their adapters
//! truly read; everything else is marked unsupported for them.
//!
//! Wording is not here: `label` and `why` are i18n keys (`params.*`), so both interface languages say the same
//! thing about the same control.

use serde::Serialize;
use serde_json::{json, Value};

use crate::kvsupport::{self, Facts};
use crate::types::{EngineId, Tuning};

/// One control of the editor.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ParamSpec {
    /// The field of the launch file this control edits (`context`, `tuning.cache_type`, ...).
    pub key: &'static str,
    /// The control the screen draws: bool, number, enum, text, path, cards, raw.
    pub kind: &'static str,
    /// `basics`, `memory`, `speed` or `advanced`.
    pub group: &'static str,
    /// Folded behind "more options" (one level below the group).
    pub advanced: bool,
    /// Short label, an i18n key.
    pub label: &'static str,
    /// One line on what it changes, an i18n key.
    pub description: &'static str,
    /// `tokens`, `layers`, `threads`, `requests`, `MiB`, `GiB`, `none`.
    pub unit: &'static str,
    /// Plinth's default when the file leaves the field out.
    pub default: Value,
    /// Enum choices, empty for the other kinds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<&'static str>,
    /// A change is applied by the next start or restart, never to a running engine.
    pub requires_restart: bool,
    /// The engines whose adapter reads this field.
    pub engines: Vec<&'static str>,
    /// The file formats the option can launch (`gguf`, `strata`, `basalt`).
    pub formats: Vec<&'static str>,
    /// Is this control offered for the engine being edited?
    pub supported: bool,
    /// Why it is not (`engine_has_no_option`, `format_only`), an i18n key; empty when supported.
    pub why_not: &'static str,
    /// What has to be said beside the control, whatever value is chosen: each reason as an i18n key and as the English
    /// sentence (the conversation cache precision has them, because what Plinth writes there is a request the engine
    /// may answer differently). Empty for a control with nothing to say.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<kvsupport::Note>,
}

fn spec(key: &'static str, kind: &'static str, group: &'static str, label: &'static str, why: &'static str, unit: &'static str, default: Value, requires_restart: bool, engines: &[&'static str], formats: &[&'static str], advanced: bool) -> ParamSpec {
    ParamSpec {
        key,
        kind,
        group,
        advanced,
        label,
        description: why,
        unit,
        default,
        options: Vec::new(),
        requires_restart,
        engines: engines.to_vec(),
        formats: formats.to_vec(),
        supported: true,
        why_not: "",
        notes: Vec::new(),
    }
}

fn with_options(mut p: ParamSpec, options: &[&'static str]) -> ParamSpec {
    p.options = options.to_vec();
    p
}

/// Every control of `engine`'s catalog, in the order the editor draws it, with nothing known about a build or a model.
/// `strata_native` is the `.strata` pack route, which reads fewer options than the GGUF route (see [`Tuning::supported`]).
pub fn catalog(engine: EngineId, strata_native: bool) -> Vec<ParamSpec> {
    catalog_with(engine, strata_native, &Facts::default())
}

/// [`catalog`] with what is known about the launch: the build, the pack and the cards. Only the conversation cache
/// precision reads them today, and it reads them through the one judge ([`crate::kvsupport`]) the plans, the launch
/// config and the preview use as well — so the screen never offers a precision the launch would not write, and never
/// hides one it would.
pub fn catalog_with(engine: EngineId, strata_native: bool, facts: &Facts) -> Vec<ParamSpec> {
    let all = EngineId::ALL.map(|e| e.as_str());
    let llama = &["llama_cpp"];
    let strata_formats = if strata_native { &["strata"][..] } else { &["gguf"][..] };
    let mut v = vec![
        // ---- basics: enough to start well, on every engine ----
        spec("context", "number", "basics", "params.context", "params.context_why", "none", json!(null), true, &all, &["gguf", "strata", "basalt", "ninfer"], false),
        with_options(
            spec("engine", "enum", "basics", "params.engine", "params.engine_why", "none", json!("llama_cpp"), true, &all, &["gguf", "strata", "basalt", "ninfer"], false),
            &["llama_cpp", "ninfer", "strata", "polystrata", "basalt"],
        ),
        with_options(
            spec("preset", "enum", "basics", "params.preset", "params.preset_why", "none", json!("balanced"), true, &all, &["gguf", "strata", "basalt", "ninfer"], false),
            &["balanced", "long_context", "low_vram"],
        ),
        with_options(spec("alias", "text", "basics", "params.alias", "params.alias_why", "none", json!(null), true, &all, &["gguf", "strata", "basalt", "ninfer"], true), &[]),
        // ---- memory: what the launch keeps where ----
        spec("gpu_layers", "number", "memory", "params.gpu_layers", "params.gpu_layers_why", "layers", json!(null), true, llama, &["gguf", "strata", "basalt"], false),
        spec("n_cpu_moe", "number", "memory", "params.cpu_moe", "params.cpu_moe_why", "layers", json!(null), true, llama, &["gguf", "strata", "basalt"], false),
        spec("tuning.vram_reserve_mib", "number", "memory", "params.vram_reserve", "params.vram_reserve_why", "MiB", json!(null), true, &["strata", "polystrata", "llama_cpp"], &["gguf", "strata"], true),
        spec("tuning.ram_keep_gib", "number", "memory", "params.ram_keep", "params.ram_keep_why", "GiB", json!(null), true, &["strata"], strata_formats, true),
        // ---- speed: makes a launch faster or smaller, never changes what it produces ----
        with_options(spec("tuning.cache_type", "enum", "speed", "params.cache_type", "params.cache_type_why", "none", json!(null), true, &["llama_cpp", "strata", "polystrata", "basalt"], &["gguf", "strata", "basalt"], false), &["f16", "q8_0", "q4_0"]),
        // Forked for 8 GB / 32 GB Windows machines: Basalt reads these as keys of its generated config.
        // They stay opt-in, so a launch that does not set them writes the upstream config unchanged.
        spec("tuning.resident_experts", "bool", "memory", "params.resident_experts", "params.resident_experts_why", "none", json!(null), true, &["basalt"], &["basalt"], false),
        spec("tuning.resident_budget_gib", "number", "memory", "params.resident_budget", "params.resident_budget_why", "GiB", json!(null), true, &["basalt"], &["basalt"], true),
        spec("tuning.spec", "number", "speed", "params.spec", "params.spec_why", "tokens", json!(null), true, &["basalt"], &["basalt"], true),
        // An explicit, on-demand YaRN extension (issue #279). llama.cpp is the one engine whose flags Plinth has read;
        // the others are not offered here and a saved value for them is a plan warning, never a silent second scaling.
        spec("tuning.yarn_target", "number", "speed", "params.yarn_target", "params.yarn_target_why", "tokens", json!(null), true, &["llama_cpp"], &["gguf"], true),
        with_options(spec("tuning.flash_attn", "bool", "speed", "params.flash_attn", "params.flash_attn_why", "none", json!(null), true, llama, &["gguf", "strata", "basalt"], false), &[]),
        with_options(spec("tuning.batch", "enum", "speed", "params.batch", "params.batch_why", "tokens", json!(null), true, llama, &["gguf", "strata", "basalt"], false), &["128", "256", "512", "1024", "2048"]),
        spec("tuning.threads", "number", "speed", "params.threads", "params.threads_why", "threads", json!(null), true, &["llama_cpp", "strata", "polystrata"], &["gguf", "strata"], false),
        // The request-slot count of one instance: llama.cpp takes `-np`, Basalt takes `max-running` in its generated
        // config (issue #362). The other engines keep their own concurrency settings, so the value is not offered there.
        spec("tuning.parallel", "number", "speed", "params.parallel", "params.parallel_why", "requests", json!(null), true, &["llama_cpp", "basalt", "ninfer"], &["gguf", "strata", "basalt", "ninfer"], true),
        with_options(spec("tuning.drafting", "enum", "speed", "params.drafting", "params.drafting_why", "none", json!(null), true, &["llama_cpp", "polystrata", "ninfer"], &["gguf", "strata", "ninfer"], false), &["auto", "mtp", "off"]),
        spec("tuning.devices", "cards", "speed", "params.devices", "params.devices_why", "none", json!(null), true, &all, &["gguf", "strata", "basalt", "ninfer"], false),
        spec("tuning.projector_on_cpu", "bool", "advanced", "params.projector_on_cpu", "params.projector_on_cpu_why", "none", json!(null), true, llama, &["gguf", "strata", "basalt"], false),
        with_options(spec("tuning.conversation_cache_mib", "number", "advanced", "params.conversation_cache", "params.conversation_cache_why", "MiB", json!(null), true, &["strata", "polystrata"], &["gguf", "strata"], false), &["auto"]),
        spec("tuning.checkpoint_pool_mib", "number", "advanced", "params.checkpoint_pool", "params.checkpoint_pool_why", "MiB", json!(null), true, &["basalt"], &["basalt"], true),
        spec("tuning.fit_max_tokens", "bool", "advanced", "params.fit_max_tokens", "params.fit_max_tokens_why", "none", json!(null), true, &["basalt"], &["basalt"], true),
        // Issue #377: the Strata GGUF route's own two options. `--mmap-experts` has been passed on every start until now, so it
        // is a memory choice here (mapped, or every expert loaded into RAM); the external picture reader's device and its
        // per-picture image limit are the advanced reader choices. The native pack route reads pictures inside the engine and
        // has neither, so `Tuning::supported` keeps them off that route and the catalog draws them disabled.
        spec("tuning.mmap_experts", "bool", "memory", "params.mmap_experts", "params.mmap_experts_why", "none", json!(null), true, &["strata"], &["gguf"], false),
        spec("tuning.vision_gpu", "bool", "advanced", "params.vision_device", "params.vision_device_why", "none", json!(null), true, &["strata"], &["gguf"], false),
        spec("tuning.vision_max_tokens", "number", "advanced", "params.vision_tokens", "params.vision_tokens_why", "tokens", json!(null), true, &["strata"], &["gguf"], false),
        spec("tuning.pool_workers", "number", "advanced", "params.pool_workers", "params.pool_workers_why", "workers", json!(null), true, &["strata"], strata_formats, false),
        spec("tuning.prefill", "number", "advanced", "params.prefill", "params.prefill_why", "tokens", json!(null), true, &["strata", "ninfer"], &["gguf", "strata", "ninfer"], false),
        with_options(spec("extra_args", "raw", "advanced", "params.extra_args", "params.extra_args_why", "none", json!([]), true, &all, &["gguf", "strata", "basalt", "ninfer"], false), &[]),
        // A review-only switch: embeddings are a launch mode, but the editor leaves it to the prepare flow.
        with_options(spec("embedding", "bool", "advanced", "params.embedding", "params.embedding_why", "none", json!(false), true, llama, &["gguf", "strata", "basalt"], false), &[]),
    ];
    // The conversation cache precision is the one control whose choices come from the shared judge rather than from a
    // list written here: PolyStrata keeps its own `nvfp4`, Basalt offers `nvfp4` (issue #279), and what the screen says
    // beside the control is what the judge says about this engine.
    if let Some(c) = v.iter_mut().find(|p| p.key == "tuning.cache_type") {
        c.options = kvsupport::options(engine, facts);
        c.notes = kvsupport::control_notes(engine, facts);
    }
    // The request-slot count is one instance's concurrency on every engine, but Basalt takes it in its generated config
    // (`max-running`; `parallel` on v0.6.2) and gives every slot a whole conversation from its KV pool. The llama.cpp
    // sentence ("the context is shared between them") would describe another engine, so Basalt gets its own.
    if engine == EngineId::Basalt {
        if let Some(p) = v.iter_mut().find(|p| p.key == "tuning.parallel") {
            p.description = "params.parallel_why_basalt";
        }
    }
    if engine == EngineId::Ninfer {
        if let Some(p) = v.iter_mut().find(|p| p.key == "tuning.parallel") {
            p.description = "params.parallel_why_ninfer";
        }
        if let Some(p) = v.iter_mut().find(|p| p.key == "tuning.prefill") {
            p.description = "params.prefill_why_ninfer";
        }
        if let Some(p) = v.iter_mut().find(|p| p.key == "tuning.drafting") {
            p.description = "params.drafting_why_ninfer";
        }
        v.extend(ninfer_specs(facts));
    }
    annotate(&mut v, engine, strata_native);
    if engine == EngineId::Ninfer {
        apply_ninfer_caps(&mut v, facts);
    }
    v
}

fn ninfer_specs(facts: &Facts) -> Vec<ParamSpec> {
    let nf = facts.ninfer.as_ref();
    // Unknown capabilities keep the optional KV-ring controls available for a manual attempt;
    // a probed build that lacks the switches still hides them.
    let ring_known = nf.is_some_and(|n| n.caps.kvmem_ring || !n.caps.probed);
    let mut v = vec![
        with_options(spec("tuning.ninfer_vision", "bool", "basics", "params.ninfer_vision", "params.ninfer_vision_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true), &[]),
        with_options(spec("tuning.ninfer_kv_dtype", "enum", "memory", "params.ninfer_kv_dtype", "params.ninfer_kv_dtype_why", "none", json!("k8v4"), true, &["ninfer"], &["ninfer"], false), &["bf16", "int8", "fp8", "rk8v4", "rk4v4", "rk4v4-e8", "rk2v4-e8", "nvfp4", "k8v4"]),
        spec("tuning.ninfer_kv_capacity", "number", "memory", "params.ninfer_kv_capacity", "params.ninfer_kv_capacity_why", "tokens", json!(null), true, &["ninfer"], &["ninfer"], false),
        spec("tuning.ninfer_host_kv_mib", "number", "memory", "params.ninfer_host_kv_mib", "params.ninfer_host_kv_mib_why", "MiB", json!(null), true, &["ninfer"], &["ninfer"], false),
        spec("tuning.ninfer_host_cache_mib", "number", "memory", "params.ninfer_host_cache_mib", "params.ninfer_host_cache_mib_why", "MiB", json!(null), true, &["ninfer"], &["ninfer"], true),
        spec("tuning.ninfer_kv_headroom_mib", "number", "memory", "params.ninfer_kv_headroom_mib", "params.ninfer_kv_headroom_mib_why", "MiB", json!(null), true, &["ninfer"], &["ninfer"], true),
        with_options(spec("tuning.ninfer_cuda_graphs", "bool", "speed", "params.ninfer_cuda_graphs", "params.ninfer_cuda_graphs_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true), &[]),
        spec("tuning.ninfer_cuda_graph_allowance_mib", "number", "speed", "params.ninfer_cuda_graph_allowance_mib", "params.ninfer_cuda_graph_allowance_mib_why", "MiB", json!(null), true, &["ninfer"], &["ninfer"], true),
        spec("tuning.ninfer_disk_kv_path", "path", "memory", "params.ninfer_disk_kv_path", "params.ninfer_disk_kv_path_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true),
        spec("tuning.ninfer_disk_kv_gib", "number", "memory", "params.ninfer_disk_kv_gib", "params.ninfer_disk_kv_gib_why", "GiB", json!(null), true, &["ninfer"], &["ninfer"], true),
        with_options(spec("tuning.ninfer_disk_kv_restore", "bool", "memory", "params.ninfer_disk_kv_restore", "params.ninfer_disk_kv_restore_why", "none", json!(false), true, &["ninfer"], &["ninfer"], true), &[]),
    ];
    if ring_known {
        v.extend([
            with_options(spec("tuning.ninfer_kv_ring", "bool", "memory", "params.ninfer_kv_ring", "params.ninfer_kv_ring_why", "none", json!(null), true, &["ninfer"], &["ninfer"], false), &[]),
            spec("tuning.ninfer_kv_ring_window", "number", "memory", "params.ninfer_kv_ring_window", "params.ninfer_kv_ring_window_why", "tokens", json!(null), true, &["ninfer"], &["ninfer"], false),
            spec("tuning.ninfer_kv_ring_retrieve", "number", "memory", "params.ninfer_kv_ring_retrieve", "params.ninfer_kv_ring_retrieve_why", "tokens", json!(null), true, &["ninfer"], &["ninfer"], false),
        ]);
    }
    v.extend([
        spec("tuning.ninfer_default_max_tokens", "number", "speed", "params.ninfer_default_max_tokens", "params.ninfer_default_max_tokens_why", "tokens", json!(null), true, &["ninfer"], &["ninfer"], false),
        with_options(spec("tuning.ninfer_reasoning_effort", "enum", "speed", "params.ninfer_reasoning_effort", "params.ninfer_reasoning_effort_why", "none", json!("none"), true, &["ninfer"], &["ninfer"], false), &["none", "minimal", "low", "medium", "high", "xhigh", "max"]),
        spec("tuning.ninfer_thinking_budget", "number", "advanced", "params.ninfer_thinking_budget", "params.ninfer_thinking_budget_why", "tokens", json!(null), true, &["ninfer"], &["ninfer"], true),
        spec("tuning.ninfer_temperature", "number", "speed", "params.ninfer_temperature", "params.ninfer_temperature_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true),
        spec("tuning.ninfer_top_p", "number", "speed", "params.ninfer_top_p", "params.ninfer_top_p_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true),
        spec("tuning.ninfer_top_k", "number", "speed", "params.ninfer_top_k", "params.ninfer_top_k_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true),
        spec("tuning.ninfer_presence_penalty", "number", "advanced", "params.ninfer_presence_penalty", "params.ninfer_presence_penalty_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true),
        spec("tuning.ninfer_min_p", "number", "advanced", "params.ninfer_min_p", "params.ninfer_min_p_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true),
        with_options(spec("tuning.ninfer_greedy", "bool", "advanced", "params.ninfer_greedy", "params.ninfer_greedy_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true), &[]),
        with_options(spec("tuning.ninfer_structured_output", "bool", "advanced", "params.ninfer_structured_output", "params.ninfer_structured_output_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true), &[]),
        with_options(spec("tuning.ninfer_vision_residency", "enum", "advanced", "params.ninfer_vision_residency", "params.ninfer_vision_residency_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true), &["resident", "overlay", "cpu"]),
        spec("tuning.ninfer_vision_max_merged", "number", "advanced", "params.ninfer_vision_max_merged", "params.ninfer_vision_max_merged_why", "tokens", json!(null), true, &["ninfer"], &["ninfer"], true),
        spec("tuning.ninfer_media_cache_mib", "number", "advanced", "params.ninfer_media_cache_mib", "params.ninfer_media_cache_mib_why", "MiB", json!(null), true, &["ninfer"], &["ninfer"], true),
        with_options(spec("tuning.ninfer_context_cache_policy", "enum", "advanced", "params.ninfer_context_cache_policy", "params.ninfer_context_cache_policy_why", "none", json!("rolling"), true, &["ninfer"], &["ninfer"], true), &["default", "rolling"]),
        spec("tuning.ninfer_max_shared_prefixes", "number", "advanced", "params.ninfer_max_shared_prefixes", "params.ninfer_max_shared_prefixes_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true),
        with_options(spec("tuning.ninfer_derive_session_keys", "bool", "advanced", "params.ninfer_derive_session_keys", "params.ninfer_derive_session_keys_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true), &[]),
        with_options(spec("tuning.ninfer_auto_long_anchors", "bool", "advanced", "params.ninfer_auto_long_anchors", "params.ninfer_auto_long_anchors_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true), &[]),
        spec("tuning.ninfer_long_anchor_spacing", "number", "advanced", "params.ninfer_long_anchor_spacing", "params.ninfer_long_anchor_spacing_why", "tokens", json!(null), true, &["ninfer"], &["ninfer"], true),
        spec("tuning.ninfer_draft_tokens", "number", "advanced", "params.ninfer_draft_tokens", "params.ninfer_draft_tokens_why", "none", json!(null), true, &["ninfer"], &["ninfer"], true),
        spec("tuning.ninfer_mtp_attention_window", "number", "advanced", "params.ninfer_mtp_attention_window", "params.ninfer_mtp_attention_window_why", "tokens", json!(null), true, &["ninfer"], &["ninfer"], true),
    ]);
    v
}

fn apply_ninfer_caps(v: &mut [ParamSpec], facts: &Facts) {
    let Some(nf) = facts.ninfer.as_ref() else { return };
    let caps = &nf.caps;
    for p in v.iter_mut() {
        if !p.supported {
            continue;
        }
        let flag = match p.key {
            "context" => Some("--max-context"),
            "tuning.prefill" => Some("--prefill-chunk"),
            "tuning.parallel" => Some("--max-concurrency"),
            "tuning.drafting" => Some("--spec"),
            "tuning.ninfer_kv_dtype" => Some("--kv-dtype"),
            "tuning.ninfer_kv_capacity" => Some("--kv-capacity"),
            "tuning.ninfer_host_kv_mib" => Some("--host-kv-mib"),
            "tuning.ninfer_host_cache_mib" => Some("--host-cache-mib"),
            "tuning.ninfer_kv_headroom_mib" => Some("--kv-headroom-mib"),
            "tuning.ninfer_cuda_graphs" => Some("--no-cuda-graph"),
            "tuning.ninfer_cuda_graph_allowance_mib" => Some("--cuda-graph-allowance-mib"),
            "tuning.ninfer_disk_kv_path" => Some("--disk-kv-path"),
            "tuning.ninfer_disk_kv_gib" => Some("--disk-kv-gib"),
            "tuning.ninfer_disk_kv_restore" => Some("--disk-kv-restore"),
            "tuning.ninfer_default_max_tokens" => Some("--default-max-tokens"),
            "tuning.ninfer_reasoning_effort" => Some("--default-reasoning-effort"),
            "tuning.ninfer_thinking_budget" => Some("--default-thinking-budget"),
            "tuning.ninfer_temperature" => Some("--temperature"),
            "tuning.ninfer_top_p" => Some("--top-p"),
            "tuning.ninfer_top_k" => Some("--top-k"),
            "tuning.ninfer_presence_penalty" => Some("--presence-penalty"),
            "tuning.ninfer_min_p" => Some("--min-p"),
            "tuning.ninfer_greedy" => Some("--greedy"),
            "tuning.ninfer_structured_output" => Some("--structured-output"),
            "tuning.ninfer_vision" => Some("--vision"),
            "tuning.ninfer_vision_residency" => Some("--vision-residency"),
            "tuning.ninfer_vision_max_merged" => Some("--vision-max-merged"),
            "tuning.ninfer_media_cache_mib" => Some("--media-cache-mib"),
            "tuning.ninfer_context_cache_policy" => Some("--context-cache-policy"),
            "tuning.ninfer_max_shared_prefixes" => Some("--max-shared-prefixes"),
            "tuning.ninfer_derive_session_keys" => Some("--derive-session-keys"),
            "tuning.ninfer_auto_long_anchors" => Some("--auto-long-anchors"),
            "tuning.ninfer_long_anchor_spacing" => Some("--long-anchor-spacing"),
            "tuning.ninfer_draft_tokens" => Some("--draft-tokens"),
            "tuning.ninfer_mtp_attention_window" => Some("--mtp-attention-window"),
            _ => None,
        };
        if let Some(flag) = flag {
            if !caps.probed {
                // Unknown is not evidence of absence: keep manual controls editable and let the
                // UI explain that this build's options have not been read yet.
                p.why_not = "build_capabilities_unknown";
            } else if !caps.has(flag) {
                // A build that answered --help explicitly lacks this flag: keep the confirmed refusal.
                p.supported = false;
                p.why_not = "engine_has_no_option";
                p.default = Value::Null;
            }
        }
        if !caps.probed && matches!(p.key, "tuning.ninfer_kv_ring" | "tuning.ninfer_kv_ring_window" | "tuning.ninfer_kv_ring_retrieve") {
            p.why_not = "build_capabilities_unknown";
        }
    }
    if !caps.kv_dtypes.is_empty() {
        if let Some(p) = v.iter_mut().find(|p| p.key == "tuning.ninfer_kv_dtype") {
            p.options.retain(|o| caps.kv_dtypes.iter().any(|d| d == o));
        }
    }
    if !caps.vision_residency.is_empty() {
        if let Some(p) = v.iter_mut().find(|p| p.key == "tuning.ninfer_vision_residency") {
            p.options.retain(|o| caps.vision_residency.iter().any(|d| d == o));
        }
    }
    if !caps.reasoning_efforts.is_empty() {
        if let Some(p) = v.iter_mut().find(|p| p.key == "tuning.ninfer_reasoning_effort") {
            p.options.retain(|o| caps.reasoning_efforts.iter().any(|d| d == o));
        }
    }
    if !caps.context_cache_policies.is_empty() {
        if let Some(p) = v.iter_mut().find(|p| p.key == "tuning.ninfer_context_cache_policy") {
            p.options.retain(|o| caps.context_cache_policies.iter().any(|d| d == o));
        }
    }
}

fn annotate(v: &mut [ParamSpec], engine: EngineId, strata_native: bool) {
    for p in v {
        // The tuning list is the adapters' own (`Tuning::supported`), so a field the adapter ignores is marked
        // unsupported even when the engine name is in the catalog's claim.
        let tuning_ok = match p.key.strip_prefix("tuning.") {
            Some(k) => Tuning::supported(engine, strata_native).contains(&k),
            None => true,
        };
        let engine_ok = p.engines.contains(&engine.as_str()) && tuning_ok;
        let format_ok = match engine {
            EngineId::Strata => p.formats.contains(&(if strata_native { "strata" } else { "gguf" })),
            EngineId::Basalt => p.formats.contains(&"basalt"),
            // `.gguf` is what llama.cpp and PolyStrata launch
            EngineId::LlamaCpp | EngineId::Polystrata => p.formats.contains(&"gguf"),
            // NInfer launches native `.ninfer` packs; its catalog and presets live below.
            EngineId::Ninfer => p.formats.contains(&"ninfer"),
        };
        p.supported = engine_ok && format_ok;
        p.why_not = if !engine_ok {
            "engine_has_no_option"
        } else if !format_ok {
            "format_only"
        } else {
            ""
        };
        // An engine with no capability schema shows only what is verified; the screen says so.
        if !p.supported {
            p.default = Value::Null;
        }
    }
}

/// The tuning fields the engine truly reads, from [`Tuning::supported`]; the editor uses this, not a copy of the
/// list above, to enable the controls.
pub fn supported_fields(engine: EngineId, strata_native: bool) -> Vec<String> {
    Tuning::supported(engine, strata_native).iter().map(|f| format!("tuning.{f}")).collect()
}

/// What the catalog can say about `engine` for `model`: the facts the shared judge reads and
/// the selected build's cached capabilities. Catalog reads never run an executable; a cache
/// miss is "unknown", never a successful probe of whichever build happened to sort first.
/// Facts for an explicit catalog build that could not be resolved to any installed build (malformed,
/// version-only after removal, or missing backend): capabilities stay unknown, never the active default.
pub fn facts_for_unresolved(engine: EngineId, model: Option<&crate::types::ModelFiles>) -> Facts {
    match (engine, model) {
        (EngineId::Ninfer, m) => {
            let (has_vision, has_mtp) = m.map(crate::ninfer::model_components).unwrap_or((false, false));
            Facts {
                ninfer: Some(kvsupport::NinferFacts { caps: crate::ninfer::Capabilities::default(), has_vision, has_mtp }),
                ..Default::default()
            }
        }
        _ => Facts::default(),
    }
}

pub fn facts_for(engine: EngineId, lib: &crate::library::Library, model: Option<&crate::types::ModelFiles>, build: Option<&crate::types::BuildRef>) -> Facts {
    match (engine, model) {
        (EngineId::Basalt, Some(m)) => crate::basalt::kv_facts_of(lib, m),
        (EngineId::Ninfer, m) => {
            // Explicit choices and active.json are followed exactly; a miss is unknown capabilities,
            // never a silent fallback to another installed build.
            let selected = crate::engine_build::selected_build(lib, EngineId::Ninfer, build);
            let caps = selected.map(|b| crate::ninfer::discover_for_build(&b, false)).unwrap_or_default();
            let (has_vision, has_mtp) = m.map(crate::ninfer::model_components).unwrap_or((false, false));
            Facts { ninfer: Some(kvsupport::NinferFacts { caps, has_vision, has_mtp }), ..Default::default() }
        }
        _ => Facts::default(),
    }
}

/// The catalog of every engine, for a client that wants to draw an engine picker first.
pub fn catalog_all() -> Value {
    let mut engines = serde_json::Map::new();
    for e in EngineId::ALL {
        engines.insert(e.as_str().to_string(), json!(catalog(e, false)));
    }
    json!({ "schemaVersion": crate::launchfile::SCHEMA_VERSION, "engines": engines, "advancedLevels": 2 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of<'a>(list: &'a [ParamSpec], key: &str) -> &'a ParamSpec {
        list.iter().find(|p| p.key == key).unwrap_or_else(|| panic!("no {key}"))
    }

    #[test]
    fn every_key_names_a_field_of_the_launch_file() {
        // A key the file cannot hold would be a control that does nothing. Every field is set so serde
        // serializes all of them (empty ones are left out of the file).
        use crate::types::{CacheType, ConversationCache, Drafting};
        let mut f = crate::launchfile::LaunchFile::new("o/r/main/a.gguf", EngineId::LlamaCpp);
        f.context = Some(4096);
        f.gpu_layers = Some(10);
        f.n_cpu_moe = Some(1);
        f.alias = Some("a".into());
        f.embedding = true;
        f.draft_model = Some("o/r/main/d.gguf".into());
        f.ple_gguf = Some("o/r/main/p.gguf".into());
        f.mtp = true;
        f.tuning = Tuning {
            cache_type: Some(CacheType::F16),
            flash_attn: Some(true),
            batch: Some(128),
            threads: Some(4),
            parallel: Some(1),
            ram_keep_gib: Some(1),
            vram_reserve_mib: Some(1),
            pool_workers: Some(1),
            prefill: Some(1),
            conversation_cache_mib: Some(ConversationCache::Auto),
            projector_on_cpu: Some(true),
            drafting: Some(Drafting::Auto),
            devices: Some(crate::hardware::Devices::Auto),
            yarn_target: Some(524_288),
            // the Strata GGUF route's own two reader choices, so every catalog key has a field on the file
            mmap_experts: Some(false),
            vision_gpu: Some(true),
            vision_max_tokens: Some(512),
            ..Default::default()
        };
        f.extra_args = vec!["--temp".into()];
        let json = serde_json::to_value(&f).unwrap();
        let launch = json.as_object().unwrap();
        let tuning = launch["tuning"].as_object().unwrap();
        for p in catalog(EngineId::LlamaCpp, false) {
            let ok = match p.key.strip_prefix("tuning.") {
                Some(k) => tuning.contains_key(k),
                None => launch.contains_key(p.key),
            };
            assert!(ok, "the catalog key {} is not a launch file field", p.key);
        }
    }

    #[test]
    fn llama_cpp_has_the_full_catalog_and_core_fields_are_on_every_engine() {
        let llama = catalog(EngineId::LlamaCpp, false);
        assert!(llama.len() >= 18);
        assert!(of(&llama, "tuning.cache_type").options.contains(&"q8_0"));
        assert!(!of(&llama, "tuning.cache_type").options.contains(&"nvfp4"));
        assert!(of(&llama, "context").supported);
        assert!(of(&llama, "extra_args").supported);
        for e in EngineId::ALL {
            let c = catalog(e, false);
            assert!(of(&c, "context").supported, "{e:?} has a context");
            assert!(of(&c, "extra_args").supported, "{e:?} keeps extra args");
        }
    }

    #[test]
    fn a_field_an_engine_has_no_option_for_is_marked_not_invented() {
        let basalt = catalog(EngineId::Basalt, false);
        let fa = of(&basalt, "tuning.flash_attn");
        assert!(!fa.supported);
        assert_eq!(fa.why_not, "engine_has_no_option");
        // the request-slot count is one instance's concurrency on Basalt too, and its sentence is Basalt's own: its
        // slots do not share one context the way llama.cpp's do
        let slots = of(&basalt, "tuning.parallel");
        assert!(slots.supported, "{slots:?}");
        assert_eq!(slots.description, "params.parallel_why_basalt");
        assert_eq!(of(&catalog(EngineId::LlamaCpp, false), "tuning.parallel").description, "params.parallel_why");
        let strata = catalog(EngineId::Strata, false);
        assert!(of(&strata, "tuning.ram_keep_gib").supported, "the GGUF route keeps RAM itself");
        let native = catalog(EngineId::Strata, true);
        assert!(!of(&native, "tuning.ram_keep_gib").supported, "the native route does not read --ram-keep-gib");
        assert!(of(&strata, "tuning.pool_workers").supported);
        assert!(!of(&native, "tuning.pool_workers").supported);
        // PolyStrata's own format is only offered for it
        assert!(of(&catalog(EngineId::Polystrata, false), "tuning.cache_type").options.contains(&"nvfp4"));
        assert!(!of(&catalog(EngineId::Strata, false), "tuning.cache_type").options.contains(&"nvfp4"));
    }

    #[test]
    fn the_strata_reader_options_are_the_gguf_routes_own_and_no_other_engines() {
        // The external picture reader (strata-vision.exe) and `--mmap-experts` exist on the GGUF route only: the native pack
        // route reads pictures itself and takes no such flag, PolyStrata is not this issue's engine, and llama.cpp has its own
        // projector switch instead. A control an engine has no option for is drawn disabled, never turned into a flag.
        let gguf = catalog(EngineId::Strata, false);
        for k in ["tuning.mmap_experts", "tuning.vision_gpu", "tuning.vision_max_tokens"] {
            let p = of(&gguf, k);
            assert!(p.supported, "{k} is the GGUF route's own: {p:?}");
            assert!(p.notes.is_empty() && p.requires_restart);
        }
        let native = catalog(EngineId::Strata, true);
        for k in ["tuning.mmap_experts", "tuning.vision_gpu", "tuning.vision_max_tokens"] {
            let p = of(&native, k);
            assert!(!p.supported && p.why_not == "engine_has_no_option", "{k} on the native route: {p:?}");
        }
        for e in [EngineId::LlamaCpp, EngineId::Polystrata, EngineId::Basalt] {
            let c = catalog(e, false);
            for k in ["tuning.mmap_experts", "tuning.vision_gpu", "tuning.vision_max_tokens"] {
                let p = of(&c, k);
                assert!(!p.supported && p.why_not == "engine_has_no_option", "{e:?} must not offer {k}: {p:?}");
            }
        }
        // the image budget is not a video memory or context control: its unit is tokens and its group is advanced
        let tokens = of(&gguf, "tuning.vision_max_tokens");
        assert_eq!((tokens.group, tokens.unit, tokens.kind), ("advanced", "tokens", "number"));
    }

    #[test]
    fn basalt_offers_nvfp4_and_says_what_is_not_proven() {
        // issue #279: the native Basalt route gets the conversation cache precision, with nvfp4 beside its default
        let basalt = catalog(EngineId::Basalt, false);
        let kv = of(&basalt, "tuning.cache_type");
        assert!(kv.supported, "{kv:?}");
        assert_eq!(kv.options, ["nvfp4"]);
        // the reasons are there in both shapes a caller needs: an i18n key for the screen, an English sentence for a log
        assert!(kv.notes.iter().any(|n| n.key == "params.kv_note.basalt_control" && !n.text.is_empty()));
        assert!(kv.notes.iter().any(|n| n.key == "params.kv_note.requested_not_reported"));
        // every other engine's list is exactly what it always was
        assert_eq!(of(&catalog(EngineId::LlamaCpp, false), "tuning.cache_type").options, ["f32", "f16", "bf16", "f8_e4m3", "q8_0", "q4_0", "q4_1", "iq4_nl", "q5_0", "q5_1"]);
        assert_eq!(of(&catalog(EngineId::Strata, false), "tuning.cache_type").options, ["f16", "q8_0", "q4_0"]);
        assert_eq!(of(&catalog(EngineId::Polystrata, false), "tuning.cache_type").options, ["f16", "q8_0", "q4_0", "nvfp4"]);
        // and no other engine grew a note it never had
        for e in [EngineId::LlamaCpp, EngineId::Strata, EngineId::Polystrata] {
            assert!(of(&catalog(e, false), "tuning.cache_type").notes.is_empty(), "{e:?}");
        }
        // a control with nothing to say carries no notes at all
        assert!(of(&basalt, "tuning.devices").notes.is_empty());
    }

    #[test]
    fn the_catalog_serializes_the_notes_of_a_control() {
        let v = serde_json::to_value(catalog(EngineId::Basalt, false)).unwrap();
        let kv = v.as_array().unwrap().iter().find(|p| p["key"] == "tuning.cache_type").unwrap();
        assert_eq!(kv["options"], serde_json::json!(["nvfp4"]));
        assert!(kv["notes"].as_array().is_some_and(|n| n.iter().all(|x| x["key"].is_string() && x["text"].is_string())));
        // a control without notes leaves the field out entirely
        let d = v.as_array().unwrap().iter().find(|p| p["key"] == "tuning.devices").unwrap();
        assert!(d.get("notes").is_none());
    }

    #[test]
    fn every_control_says_it_needs_a_restart_and_has_a_default() {
        for p in catalog(EngineId::LlamaCpp, false) {
            assert!(p.requires_restart, "{}: no hot apply in this editor", p.key);
            assert!(!p.label.is_empty() && !p.description.is_empty());
        }
        assert_eq!(catalog_all()["advancedLevels"], 2);
    }

    #[test]
    fn the_supported_tuning_list_is_the_adapters_own() {
        assert_eq!(
            supported_fields(EngineId::LlamaCpp, false),
            ["tuning.cache_type", "tuning.flash_attn", "tuning.batch", "tuning.threads", "tuning.parallel", "tuning.projector_on_cpu", "tuning.drafting", "tuning.devices", "tuning.yarn_target"]
        );
        // the GGUF route's two reader options sit beside the flags it has always taken; the native route keeps its short list
        assert_eq!(
            supported_fields(EngineId::Strata, false),
            ["tuning.cache_type", "tuning.vram_reserve_mib", "tuning.ram_keep_gib", "tuning.pool_workers", "tuning.prefill", "tuning.conversation_cache_mib", "tuning.devices", "tuning.mmap_experts", "tuning.vision_gpu", "tuning.vision_max_tokens"]
        );
        assert_eq!(supported_fields(EngineId::Strata, true), ["tuning.cache_type", "tuning.vram_reserve_mib", "tuning.devices"]);
        assert_eq!(supported_fields(EngineId::Polystrata, false), ["tuning.cache_type", "tuning.threads", "tuning.vram_reserve_mib", "tuning.conversation_cache_mib", "tuning.drafting", "tuning.devices"]);
    }

    #[test]
    fn ninfer_catalog_exposes_core_and_discovered_options() {
        let base = catalog(EngineId::Ninfer, false);
        assert!(of(&base, "context").supported);
        assert!(of(&base, "engine").supported);
        assert!(of(&base, "alias").supported);
        assert!(of(&base, "extra_args").supported);
        assert!(of(&base, "tuning.parallel").supported);
        assert!(of(&base, "tuning.prefill").supported);
        assert!(of(&base, "tuning.drafting").supported);
        assert!(of(&base, "tuning.devices").supported);
        assert_eq!(of(&base, "tuning.parallel").description, "params.parallel_why_ninfer");
        assert!(of(&base, "tuning.ninfer_kv_dtype").supported);
        assert_eq!(of(&base, "tuning.ninfer_vision").group, "basics", "the vision switch stays next to context and preset, not in the folded advanced group");
        assert!(!base.iter().any(|p| p.key == "tuning.ninfer_kv_ring"), "the optional KV ring is shown only after discovery");

        let mut flags = std::collections::BTreeSet::new();
        for f in ["--host", "--port", "--model-id", "--max-context", "--kv-capacity", "--kv-dtype", "--host-kv-mib"] {
            flags.insert(f.to_string());
        }
        let caps = crate::ninfer::Capabilities { probed: true, flags, ..Default::default() };
        let facts = Facts {
            ninfer: Some(crate::kvsupport::NinferFacts { caps, has_vision: true, has_mtp: true }),
            ..Default::default()
        };
        let found = catalog_with(EngineId::Ninfer, false, &facts);
        assert!(of(&found, "tuning.ninfer_kv_dtype").supported);
        assert!(!of(&found, "tuning.ninfer_disk_kv_path").supported);
        assert!(!found.iter().any(|p| p.key == "tuning.ninfer_kv_ring"));

        let mut flags = std::collections::BTreeSet::new();
        for f in [
            "--host", "--port", "--model-id", "--max-context", "--kv-capacity", "--kv-dtype", "--host-kv-mib",
            "--disk-kv-path", "--disk-kv-gib", "--disk-kv-restore", "--vision", "--vision-residency", "--vision-max-merged",
            "--min-p", "--greedy", "--structured-output", "--host-cache-mib", "--kv-headroom-mib",
        ] {
            flags.insert(f.to_string());
        }
        let caps = crate::ninfer::Capabilities { probed: true, flags, kvmem_ring: true, ..Default::default() };
        let facts = Facts {
            ninfer: Some(crate::kvsupport::NinferFacts { caps, has_vision: true, has_mtp: true }),
            ..Default::default()
        };
        let found = catalog_with(EngineId::Ninfer, false, &facts);
        assert!(of(&found, "tuning.ninfer_disk_kv_path").supported);
        assert!(of(&found, "tuning.ninfer_kv_ring").supported);
        assert!(of(&found, "tuning.ninfer_kv_ring_window").supported);
        assert!(of(&found, "tuning.ninfer_vision").supported);
        assert_eq!(of(&found, "tuning.ninfer_vision").group, "basics");
        assert!(of(&found, "tuning.ninfer_vision_residency").supported);
    }

    #[test]
    fn ninfer_catalog_uses_the_selected_build_cache_and_never_probes_on_a_miss() {
        use crate::adapter::EngineAdapter;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        std::fs::create_dir_all(&source).unwrap();
        for name in ["ninfer-serve-86.exe", "ninfer-serve-120a.exe", "ninfer-serve-89.exe"] {
            std::fs::write(source.join(name), b"not runnable: a catalog read must not execute this").unwrap();
        }
        let adapter = crate::ninfer::NinferAdapter::new(crate::library::Library::new(dir.path().join("library")))
            .with_scan_dir(source.clone(), "test");
        let found = adapter.discover_existing_readonly();
        let sink = crate::adapter::NoProgress;
        let first = adapter.import(found.iter().find(|f| f.version == "86").unwrap(), &sink).unwrap();
        let second = adapter.import(found.iter().find(|f| f.version == "120a").unwrap(), &sink).unwrap();
        let missing = adapter.import(found.iter().find(|f| f.version == "89").unwrap(), &sink).unwrap();
        let caps = |flag: &str, dtype: &str| crate::ninfer::Capabilities {
            probed: true,
            flags: [flag, "--max-context", "--kv-dtype"].into_iter().map(str::to_string).collect(),
            kv_dtypes: vec![dtype.into()],
            ..Default::default()
        };
        crate::ninfer::remember_for_test(&first, &caps("--device", "bf16"));
        crate::ninfer::remember_for_test(&second, &caps("--disk-kv-path", "fp8"));

        let lib = adapter.library();
        let facts = facts_for(EngineId::Ninfer, lib, None, Some(&second.build));
        assert!(facts.ninfer.as_ref().unwrap().caps.has("--disk-kv-path"));
        assert!(!facts.ninfer.as_ref().unwrap().caps.has("--device"));
        assert_eq!(facts.ninfer.as_ref().unwrap().caps.kv_dtypes, ["fp8"]);
        let selected = catalog_with(EngineId::Ninfer, false, &facts);
        assert!(of(&selected, "tuning.ninfer_disk_kv_path").supported);

        // Selecting the second of two installed builds is explicit; the active pointer is the
        // selection used when no build is named.
        crate::active::write(lib, EngineId::Ninfer, &second.build.dir_name(), None, "test selection").unwrap();
        let active = facts_for(EngineId::Ninfer, lib, None, None);
        assert!(active.ninfer.as_ref().unwrap().caps.has("--disk-kv-path"));
        assert!(!active.ninfer.as_ref().unwrap().caps.has("--device"));

        // A probe that answered without the option is a definite "no option", unlike a cache miss.
        let probed = catalog_with(EngineId::Ninfer, false, &facts_for(EngineId::Ninfer, lib, None, Some(&first.build)));
        let absent = of(&probed, "tuning.ninfer_disk_kv_path");
        assert!(!absent.supported);
        assert_eq!(absent.why_not, "engine_has_no_option");

        // The same non-active explicit selection survives preparation, not only the catalog facts.
        let model_path = dir.path().join("demo.ninfer");
        std::fs::write(&model_path, b"fixture").unwrap();
        let model = crate::types::ModelFiles {
            name: "demo".into(), shards: vec![model_path], total_bytes: 7, facts: Default::default(), companions: vec![],
        };
        let explicit_plan = adapter.plan(&model, &crate::types::LaunchOptions { build: Some(first.build.clone()), ..Default::default() }).unwrap();
        assert_eq!(explicit_plan.build.build, first.build, "preparation keeps the explicit non-active build");
        assert_eq!(adapter.prepare(&explicit_plan, &sink).unwrap().build.build, first.build);
        let active_plan = adapter.plan(&model, &crate::types::LaunchOptions::default()).unwrap();
        assert_eq!(active_plan.build.build, second.build, "without a pin preparation follows the active build");

        let facts = facts_for(EngineId::Ninfer, lib, None, Some(&missing.build));
        assert!(!facts.ninfer.as_ref().unwrap().caps.probed, "a miss must stay unknown");
        let unknown = catalog_with(EngineId::Ninfer, false, &facts);
        // Unknown capabilities keep controls editable and say the evidence is missing, for baseline
        // and newer options alike; the preview passes explicit values rather than dropping them.
        assert!(of(&unknown, "context").supported, "a catalog cache miss must not disable manual parameters");
        assert_eq!(of(&unknown, "context").why_not, "build_capabilities_unknown");
        assert!(of(&unknown, "tuning.ninfer_vision").supported);
        assert_eq!(of(&unknown, "tuning.ninfer_vision").why_not, "build_capabilities_unknown");
        let newer = of(&unknown, "tuning.ninfer_disk_kv_path");
        assert!(newer.supported, "a newer option must stay editable while capabilities are unknown");
        assert_eq!(newer.why_not, "build_capabilities_unknown");
        assert!(!of(&unknown, "tuning.ninfer_disk_kv_path").why_not.is_empty());
        let ring = of(&unknown, "tuning.ninfer_kv_ring");
        assert!(ring.supported, "KV ring stays available for a manual attempt on an unprobed build");
        assert_eq!(ring.why_not, "build_capabilities_unknown");
        let unresolved = facts_for_unresolved(EngineId::Ninfer, None);
        assert!(!unresolved.ninfer.as_ref().unwrap().caps.probed, "an unresolved explicit selection stays unknown");
        let unresolved_catalog = catalog_with(EngineId::Ninfer, false, &unresolved);
        assert!(of(&unresolved_catalog, "tuning.ninfer_disk_kv_path").supported);
        assert_eq!(of(&unresolved_catalog, "tuning.ninfer_disk_kv_path").why_not, "build_capabilities_unknown");
        crate::active::write(lib, EngineId::Ninfer, "missing-active-dir", None, "test").unwrap();
        let broken = facts_for(EngineId::Ninfer, lib, None, None);
        assert!(!broken.ninfer.as_ref().unwrap().caps.probed, "a missing active pointer must not silently fall back to the first build");
    }
}
