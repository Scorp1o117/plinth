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
        spec("context", "number", "basics", "params.context", "params.context_why", "none", json!(null), true, &all, &["gguf", "strata", "basalt"], false),
        with_options(
            spec("engine", "enum", "basics", "params.engine", "params.engine_why", "none", json!("llama_cpp"), true, &all, &["gguf", "strata", "basalt"], false),
            &["llama_cpp", "strata", "polystrata", "basalt"],
        ),
        with_options(
            spec("preset", "enum", "basics", "params.preset", "params.preset_why", "none", json!("balanced"), true, &all, &["gguf", "strata", "basalt"], false),
            &["balanced", "long_context", "low_vram"],
        ),
        with_options(spec("alias", "text", "basics", "params.alias", "params.alias_why", "none", json!(null), true, &all, &["gguf", "strata", "basalt"], true), &[]),
        // ---- memory: what the launch keeps where ----
        spec("gpu_layers", "number", "memory", "params.gpu_layers", "params.gpu_layers_why", "layers", json!(null), true, llama, &["gguf", "strata", "basalt"], false),
        spec("n_cpu_moe", "number", "memory", "params.cpu_moe", "params.cpu_moe_why", "layers", json!(null), true, llama, &["gguf", "strata", "basalt"], false),
        spec("tuning.vram_reserve_mib", "number", "memory", "params.vram_reserve", "params.vram_reserve_why", "MiB", json!(null), true, &["strata", "polystrata", "llama_cpp"], &["gguf", "strata"], true),
        spec("tuning.ram_keep_gib", "number", "memory", "params.ram_keep", "params.ram_keep_why", "GiB", json!(null), true, &["strata"], strata_formats, true),
        // ---- speed: makes a launch faster or smaller, never changes what it produces ----
        with_options(spec("tuning.cache_type", "enum", "speed", "params.cache_type", "params.cache_type_why", "none", json!(null), true, &["llama_cpp", "strata", "polystrata", "basalt"], &["gguf", "strata", "basalt"], false), &["f16", "q8_0", "q4_0"]),
        // An explicit, on-demand YaRN extension (issue #279). llama.cpp is the one engine whose flags Plinth has read;
        // the others are not offered here and a saved value for them is a plan warning, never a silent second scaling.
        spec("tuning.yarn_target", "number", "speed", "params.yarn_target", "params.yarn_target_why", "tokens", json!(null), true, &["llama_cpp"], &["gguf"], true),
        with_options(spec("tuning.flash_attn", "bool", "speed", "params.flash_attn", "params.flash_attn_why", "none", json!(null), true, llama, &["gguf", "strata", "basalt"], false), &[]),
        with_options(spec("tuning.batch", "enum", "speed", "params.batch", "params.batch_why", "tokens", json!(null), true, llama, &["gguf", "strata", "basalt"], false), &["128", "256", "512", "1024", "2048"]),
        spec("tuning.threads", "number", "speed", "params.threads", "params.threads_why", "threads", json!(null), true, &["llama_cpp", "strata", "polystrata"], &["gguf", "strata"], false),
        // The request-slot count of one instance: llama.cpp takes `-np`, Basalt takes `max-running` in its generated
        // config (issue #362). The other engines keep their own concurrency settings, so the value is not offered there.
        spec("tuning.parallel", "number", "speed", "params.parallel", "params.parallel_why", "requests", json!(null), true, &["llama_cpp", "basalt"], &["gguf", "strata", "basalt"], true),
        with_options(spec("tuning.drafting", "enum", "speed", "params.drafting", "params.drafting_why", "none", json!(null), true, &["llama_cpp", "polystrata"], &["gguf", "strata"], false), &["auto", "mtp", "off"]),
        spec("tuning.devices", "cards", "speed", "params.devices", "params.devices_why", "none", json!(null), true, &all, &["gguf", "strata", "basalt"], false),
        spec("tuning.projector_on_cpu", "bool", "advanced", "params.projector_on_cpu", "params.projector_on_cpu_why", "none", json!(null), true, llama, &["gguf", "strata", "basalt"], false),
        with_options(spec("tuning.conversation_cache_mib", "number", "advanced", "params.conversation_cache", "params.conversation_cache_why", "MiB", json!(null), true, &["strata", "polystrata"], &["gguf", "strata"], false), &["auto"]),
        // Issue #377: the Strata GGUF route's own two options. `--mmap-experts` has been passed on every start until now, so it
        // is a memory choice here (mapped, or every expert loaded into RAM); the external picture reader's device and its
        // per-picture image limit are the advanced reader choices. The native pack route reads pictures inside the engine and
        // has neither, so `Tuning::supported` keeps them off that route and the catalog draws them disabled.
        spec("tuning.mmap_experts", "bool", "memory", "params.mmap_experts", "params.mmap_experts_why", "none", json!(null), true, &["strata"], &["gguf"], false),
        spec("tuning.vision_gpu", "bool", "advanced", "params.vision_device", "params.vision_device_why", "none", json!(null), true, &["strata"], &["gguf"], false),
        spec("tuning.vision_max_tokens", "number", "advanced", "params.vision_tokens", "params.vision_tokens_why", "tokens", json!(null), true, &["strata"], &["gguf"], false),
        spec("tuning.pool_workers", "number", "advanced", "params.pool_workers", "params.pool_workers_why", "workers", json!(null), true, &["strata"], strata_formats, false),
        spec("tuning.prefill", "number", "advanced", "params.prefill", "params.prefill_why", "tokens", json!(null), true, &["strata"], strata_formats, false),
        with_options(spec("extra_args", "raw", "advanced", "params.extra_args", "params.extra_args_why", "none", json!([]), true, &all, &["gguf", "strata", "basalt"], false), &[]),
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
    annotate(&mut v, engine, strata_native);
    v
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

/// What the catalog can say about `engine` for `model`: the facts the shared judge reads (the build that would start it
/// and the model's own metadata). No program of the engine is run and no card is touched. A model that cannot be read,
/// or an engine with nothing to read, gets the empty facts — which is "unknown", never a refusal.
pub fn facts_for(engine: EngineId, lib: &crate::library::Library, model: Option<&crate::types::ModelFiles>) -> Facts {
    match (engine, model) {
        (EngineId::Basalt, Some(m)) => crate::basalt::kv_facts_of(lib, m),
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
}
