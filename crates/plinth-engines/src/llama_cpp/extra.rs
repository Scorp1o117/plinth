//! The person's own llama.cpp arguments, resolved against the flags Plinth writes for the same launch.
//!
//! The rule is the one the Strata engines already use for `--kv`: an explicit argument is the value that runs, and Plinth
//! writes no second copy of that option. The inference flags are grouped by the canonical option they name, with every
//! spelling b12971 takes in the group (short and long, and both sides of a boolean pair). So `-ctk`, `--cache-type-k` and
//! `--cache-type-k=q8_0` are one answer; a person's `-fa off` replaces Plinth's `-fa on` instead of being appended beside it;
//! and `--spec-type draft-simple` replaces Plinth's MTP type rather than being *added* to it (upstream appends `--spec-type`
//! values, unlike most flags).
//!
//! This is deliberately not a denylist. The groups below name the options Plinth decides itself; a spelling missing from a
//! group would be an option the preview and the estimate do not see, so the table is the fix, not another name in a refusal
//! list. Safety, path, identity and network options are refused elsewhere (`types::extra_args::LLAMA_OWNED`).

use crate::types::extra_args::LLAMA_OVERRIDE_GROUPS;
use crate::types::CacheType;

/// One conversation-memory word from the person's arguments: a type the pinned engine lists, or a word Plinth cannot size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KvWord {
    Known(CacheType),
    Unknown(String),
}

impl KvWord {
    pub(crate) fn bytes(&self) -> Option<f64> {
        match self {
            KvWord::Known(c) => Some(c.bytes_per_element()),
            KvWord::Unknown(_) => None,
        }
    }

    pub(crate) fn word(&self) -> &str {
        match self {
            KvWord::Known(c) => c.as_str(),
            KvWord::Unknown(w) => w,
        }
    }
}

/// `-ngl`/`-ngld`: a number, the engine's own `auto`, or `all`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layers {
    Auto,
    All,
    N(u32),
}

/// `--cpu-moe` (all experts), or `-ncmoe N` (the first N layers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CpuMoeChoice {
    All,
    First(u32),
}

/// What the person's own arguments decide, after every alias and both sides of a boolean pair are folded together. A field is
/// `Some` when its group appears at all; the inner `None`/`Unknown` is a value Plinth cannot read, never a value it guessed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UserArgs {
    /// Canonical group labels, in the order first seen (`LLAMA_OVERRIDE_GROUPS`).
    pub named: Vec<&'static str>,
    pub context: Option<u32>,
    pub batch: Option<u32>,
    pub ubatch: Option<u32>,
    pub threads: Option<u32>,
    pub parallel: Option<u32>,
    /// `Some(None)` is the engine's own `auto`.
    pub flash: Option<Option<bool>>,
    pub cache_k: Option<KvWord>,
    pub cache_v: Option<KvWord>,
    /// The draft model / MTP cache planes (`-ctkd`/`-ctvd` and their aliases); llama.cpp defaults both to f16,
    /// independent of the target model's `-ctk`/`-ctv`.
    pub draft_cache_k: Option<KvWord>,
    pub draft_cache_v: Option<KvWord>,
    pub gpu_layers: Option<Layers>,
    pub cpu_moe: Option<CpuMoeChoice>,
    pub draft_ngl: Option<Layers>,
    /// Every `--spec-type` value the person wrote, in order (upstream appends these; Plinth's own list is dropped).
    pub spec_types: Vec<String>,
    pub device: Option<String>,
    /// `true` for `--mmproj-offload`, `false` for `--no-mmproj-offload`.
    pub mmproj_offload: Option<bool>,
}

impl UserArgs {
    pub(crate) fn names(&self, group: &str) -> bool {
        self.named.iter().any(|g| *g == group)
    }

    /// The options the person decided, as words a plan can print. `cpu_moe` and `n_cpu_moe` are one answer, so they share a
    /// phrase; the list keeps the first spelling seen.
    pub(crate) fn sentence(&self) -> Option<String> {
        if self.named.is_empty() {
            return None;
        }
        let mut words: Vec<&str> = Vec::new();
        for g in &self.named {
            let word = match *g {
                "context" => "the context",
                "parallel" => "the number of requests served at once",
                "batch" => "the batch size",
                "ubatch" => "the micro-batch",
                "threads" => "the processor threads",
                "flash" => "Flash Attention",
                "cache_k" => "the K cache type",
                "cache_v" => "the V cache type",
                "draft_cache_k" => "the draft K cache type",
                "draft_cache_v" => "the draft V cache type",
                "gpu_layers" => "the layers on the graphics card",
                "cpu_moe" | "n_cpu_moe" => "the experts kept in RAM",
                "draft_ngl" => "the draft model's layers on the graphics card",
                "spec_type" => "the speculative-decoding types",
                "device" => "the graphics cards",
                "mmproj_offload" => "the projector's placement",
                _ => continue,
            };
            if !words.contains(&word) {
                words.push(word);
            }
        }
        (!words.is_empty()).then(|| {
            format!(
                "Your own extra arguments decide {}; they are passed last and Plinth writes no second copy of those options, so the command shown here and the plan use your value.",
                words.join(", ")
            )
        })
    }

    /// A sentence for a memory estimate that cannot be sized, or `None` when every value was read.
    pub(crate) fn unknown_estimate(&self) -> Option<String> {
        let mut why = Vec::new();
        if self.names("context") && self.context.is_none() {
            why.push("the context (`-c/--ctx-size`)");
        }
        if let Some(KvWord::Unknown(w)) = &self.cache_k {
            why.push(w);
        }
        if let Some(KvWord::Unknown(w)) = &self.cache_v {
            why.push(w);
        }
        if let Some(KvWord::Unknown(w)) = &self.draft_cache_k {
            why.push(w);
        }
        if let Some(KvWord::Unknown(w)) = &self.draft_cache_v {
            why.push(w);
        }
        if self.names("gpu_layers") && matches!(self.gpu_layers, None | Some(Layers::Auto) | Some(Layers::All)) {
            why.push("the layers on the graphics card (`-ngl`)");
        }
        (!why.is_empty()).then(|| {
            format!(
                "Plinth cannot size {} from your extra arguments, so the memory estimate is marked unknown and the engine decides at start; nothing is refused.",
                why.join(", ")
            )
        })
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Context,
    Batch,
    Ubatch,
    Threads,
    Parallel,
    Flash,
    CacheK,
    CacheV,
    DraftCacheK,
    DraftCacheV,
    GpuLayers,
    CpuMoe,
    NCpuMoe,
    DraftNgl,
    SpecType,
    Device,
    MmprojOffload,
}

fn kind_of(label: &str) -> Kind {
    match label {
        "context" => Kind::Context,
        "batch" => Kind::Batch,
        "ubatch" => Kind::Ubatch,
        "threads" => Kind::Threads,
        "parallel" => Kind::Parallel,
        "flash" => Kind::Flash,
        "cache_k" => Kind::CacheK,
        "cache_v" => Kind::CacheV,
        "draft_cache_k" => Kind::DraftCacheK,
        "draft_cache_v" => Kind::DraftCacheV,
        "gpu_layers" => Kind::GpuLayers,
        "cpu_moe" => Kind::CpuMoe,
        "n_cpu_moe" => Kind::NCpuMoe,
        "draft_ngl" => Kind::DraftNgl,
        "spec_type" => Kind::SpecType,
        "device" => Kind::Device,
        "mmproj_offload" => Kind::MmprojOffload,
        _ => unreachable!("every override group has a kind"),
    }
}

fn flag_kind(flag: &str) -> Option<(&'static str, Kind)> {
    // llama.cpp's long-option lookup turns underscores into hyphens (b12971 common/arg.cpp); accept both spellings
    // for matching only and keep the person's original argument verbatim for the engine.
    let flag = crate::types::extra_args::canonical_flag(flag);
    let flag = flag.as_ref();
    LLAMA_OVERRIDE_GROUPS.iter().find_map(|(label, flags)| flags.iter().find(|f| **f == flag).map(|_| (*label, kind_of(label))))
}

/// Whether `flag` takes the next argument as its value (rather than being a bare flag).
fn takes_value(kind: Kind) -> bool {
    !matches!(kind, Kind::CpuMoe | Kind::MmprojOffload)
}

fn split_arg(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((f, v)) => (f, Some(v)),
        None => (arg, None),
    }
}

fn next_value<'a>(args: &'a [String], i: usize, inline: Option<&'a str>) -> (Option<&'a str>, usize) {
    if let Some(v) = inline {
        return (Some(v), 0);
    }
    match args.get(i + 1) {
        Some(v) => (Some(v.as_str()), 1),
        None => (None, 0),
    }
}

fn number<T: std::str::FromStr>(v: &str) -> Option<T> {
    v.trim().parse().ok()
}

fn switch(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" | "1" => Some(true),
        "off" | "false" | "no" | "0" => Some(false),
        _ => None,
    }
}

fn layers(v: &str) -> Layers {
    match v.trim().to_ascii_lowercase().as_str() {
        "auto" => Layers::Auto,
        "all" => Layers::All,
        other => number(other).map_or(Layers::Auto, Layers::N),
    }
}

fn kv(v: Option<&str>) -> KvWord {
    match v {
        Some(v) => v.parse::<CacheType>().map_or_else(|_| KvWord::Unknown(v.to_string()), KvWord::Known),
        None => KvWord::Unknown(String::new()),
    }
}

/// Parse the person's extra arguments once. Every spelling in a group is folded into the same field; the last value for a
/// single-valued option is the one that runs, and repeated `--spec-type` values are kept because the engine appends them.
pub(crate) fn parse(extra: &[String]) -> UserArgs {
    let mut out = UserArgs::default();
    let mut i = 0usize;
    while i < extra.len() {
        let arg = &extra[i];
        if !(arg.starts_with("--") || (arg.starts_with('-') && arg.len() > 1)) {
            i += 1;
            continue;
        }
        let (flag, inline) = split_arg(arg);
        let Some((label, kind)) = flag_kind(flag) else {
            i += 1;
            continue;
        };
        if !out.named.contains(&label) {
            out.named.push(label);
        }
        let (value, skip) = if takes_value(kind) { next_value(extra, i, inline) } else { (None, 0) };
        match kind {
            Kind::Context => out.context = value.and_then(number),
            Kind::Batch => out.batch = value.and_then(number),
            Kind::Ubatch => out.ubatch = value.and_then(number),
            Kind::Threads => out.threads = value.and_then(number).filter(|n| *n > 0),
            Kind::Parallel => out.parallel = value.and_then(number).filter(|n| *n > 0),
            Kind::Flash => out.flash = Some(value.and_then(switch)),
            Kind::CacheK => out.cache_k = Some(kv(value)),
            Kind::CacheV => out.cache_v = Some(kv(value)),
            Kind::DraftCacheK => out.draft_cache_k = Some(kv(value)),
            Kind::DraftCacheV => out.draft_cache_v = Some(kv(value)),
            Kind::GpuLayers => out.gpu_layers = Some(value.map_or(Layers::Auto, layers)),
            Kind::CpuMoe => out.cpu_moe = Some(CpuMoeChoice::All),
            Kind::NCpuMoe => out.cpu_moe = Some(value.and_then(number).map_or(CpuMoeChoice::First(0), CpuMoeChoice::First)),
            Kind::DraftNgl => out.draft_ngl = Some(value.map_or(Layers::Auto, layers)),
            Kind::SpecType => {
                if let Some(v) = value {
                    out.spec_types.extend(v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
                }
            }
            Kind::Device => out.device = value.map(str::to_string),
            Kind::MmprojOffload => out.mmproj_offload = Some(flag != "--no-mmproj-offload"),
        }
        i += 1 + skip;
    }
    out
}

/// Remove Plinth's own copy of every option the person decided. A value-taking flag is removed with its value; a bare flag on
/// its own. The caller appends the person's list afterwards, verbatim, so the final argv has one answer per canonical option.
pub(crate) fn filter(args: &mut Vec<String>, user: &UserArgs) {
    for group in &user.named {
        let Some((_, flags)) = LLAMA_OVERRIDE_GROUPS.iter().find(|(label, _)| label == group) else { continue };
        // `--cpu-moe` and `--n-cpu-moe` are two upstream flags for one placement decision; a person naming either replaces both.
        if matches!(*group, "cpu_moe" | "n_cpu_moe") {
            remove(args, &["-cmoe", "--cpu-moe"], false);
            remove(args, &["-ncmoe", "--n-cpu-moe"], true);
            continue;
        }
        // `--mmproj-offload`/`--no-mmproj-offload` are both in the same group already.
        let takes = takes_value(kind_of(group));
        remove(args, flags, takes);
    }
}

fn remove(args: &mut Vec<String>, flags: &[&str], takes_value: bool) {
    let mut i = 0usize;
    while i < args.len() {
        let (flag, inline) = split_arg(&args[i]);
        if flags.contains(&flag) {
            let has_inline = inline.is_some();
            args.remove(i);
            if takes_value && !has_inline && i < args.len() {
                args.remove(i);
            }
            continue;
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn over(args: &[&str]) -> UserArgs {
        parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn every_spelling_of_a_group_is_the_same_answer() {
        for (label, flags) in LLAMA_OVERRIDE_GROUPS {
            for flag in *flags {
                let args = if takes_value(kind_of(label)) { vec![flag.to_string(), "7".to_string()] } else { vec![flag.to_string()] };
                let u = parse(&args);
                assert!(u.named.contains(label), "{flag} did not name {label}");
            }
        }
        // the positive and negative sides of a boolean are one answer, not two
        assert_eq!(over(&["--mmproj-offload"]).mmproj_offload, Some(true));
        assert_eq!(over(&["--no-mmproj-offload"]).mmproj_offload, Some(false));
        assert_eq!(over(&["-ctk", "q8_0"]).cache_k.as_ref().map(KvWord::word), Some("q8_0"));
        assert_eq!(over(&["--cache-type-k=bf16"]).cache_k.as_ref().map(KvWord::word), Some("bf16"));
        // llama.cpp normalises underscores in long option names, so the same setting under that spelling is read too.
        assert_eq!(over(&["--cache_type_k", "q4_0"]).cache_k.as_ref().map(KvWord::word), Some("q4_0"));
        assert_eq!(over(&["--cache_type_k_draft", "q4_0"]).draft_cache_k.as_ref().map(KvWord::word), Some("q4_0"));
        assert_eq!(over(&["--spec_draft_type_v", "q4_0"]).draft_cache_v.as_ref().map(KvWord::word), Some("q4_0"));
    }

    #[test]
    fn the_persons_value_wins_and_plinths_duplicate_is_removed() {
        let mut base: Vec<String> = ["-c", "4096", "-np", "1", "-fa", "on", "--cache-type-k", "q8_0", "--cache-type-v", "q8_0", "-ngl", "99", "--spec-type", "draft-mtp", "--no-webui"].map(String::from).to_vec();
        let extra: Vec<String> = ["-c", "8192", "-fa", "off", "-ctk", "q4_0", "--gpu-layers=20", "--spec-type", "draft-simple", "--temp", "0.7"].map(String::from).to_vec();
        let u = parse(&extra);
        filter(&mut base, &u);
        base.extend(extra);
        assert_eq!(base, ["-np", "1", "--cache-type-v", "q8_0", "--no-webui", "-c", "8192", "-fa", "off", "-ctk", "q4_0", "--gpu-layers=20", "--spec-type", "draft-simple", "--temp", "0.7"]);
        // no option appears twice with two answers
        for (flag, count) in [("-c", 1), ("-fa", 1), ("--spec-type", 1), ("-ctk", 1)] {
            assert_eq!(base.iter().filter(|a| **a == *flag || a.starts_with(&format!("{flag}="))).count(), count, "{flag}: {base:?}");
        }
    }

    #[test]
    fn bare_flags_leave_the_next_context_override_intact() {
        for flag in ["--cpu-moe", "-cmoe", "--no-mmproj-offload", "--mmproj-offload"] {
            let user = over(&[flag, "-c", "8192"]);
            assert_eq!(user.context, Some(8192), "{flag}");
            let mut generated = ["-c", "4096", "--no-webui"].map(String::from).to_vec();
            filter(&mut generated, &user);
            assert_eq!(generated, ["--no-webui"], "{flag}");
        }
    }

    #[test]
    fn a_bare_cpu_moe_choice_replaces_both_upstream_flags() {
        let mut base: Vec<String> = ["-ngl", "99", "--cpu-moe", "--n-cpu-moe", "4", "--no-webui"].map(String::from).to_vec();
        let u = over(&["-ncmoe", "8"]);
        filter(&mut base, &u);
        base.extend(["-ncmoe".to_string(), "8".to_string()]);
        assert_eq!(base, ["-ngl", "99", "--no-webui", "-ncmoe", "8"]);
        assert_eq!(u.cpu_moe, Some(CpuMoeChoice::First(8)));
    }

    #[test]
    fn a_kv_word_the_pinned_engine_does_not_list_is_kept_but_said_unknown() {
        let u = over(&["--cache-type-k", "q3_k"]);
        assert_eq!(u.cache_k, Some(KvWord::Unknown("q3_k".into())));
        assert!(u.unknown_estimate().unwrap().contains("q3_k"));
        assert_eq!(over(&["--cache-type-k", "f8_e4m3"]).cache_k.as_ref().and_then(KvWord::bytes), Some(1.0));
    }

    #[test]
    fn a_value_that_cannot_be_read_is_named_as_unknown_not_guessed() {
        let u = over(&["-c", "many"]);
        assert!(u.named.contains(&"context"));
        assert_eq!(u.context, None);
        assert!(u.unknown_estimate().unwrap().contains("context"));
        // `-ngl auto` is the engine's own choice, not a number Plinth can size
        let u = over(&["-ngl", "auto"]);
        assert_eq!(u.gpu_layers, Some(Layers::Auto));
        assert!(u.unknown_estimate().unwrap().contains("layers"));
    }
}
