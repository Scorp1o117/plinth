//! What an engine build's own `--help` says it takes, and what Plinth therefore writes on its command line.
//!
//! Plinth used to decide this from the outside and then trust one guess about every engine: a build documented `--layer-split
//! auto` with `--split-device` (so it was spread over every card), one that did not was started on the first card. Real builds do
//! not all look like that: llama.cpp's `--device` takes a comma list (`-dev, --device <dev1,dev2,..>`), Strata's GGUF engine takes
//! a comma list in `--gpu` (`--gpu LIST ... comma-separated nvidia-smi/PCI indices`), PolyStrata documents no device flag at all
//! (its `--layer-split auto` spreads over every CUDA device the process sees), and Basalt's config names one card. So the form of
//! each flag is read from the help, never guessed from a word in a description.
//!
//! [`parse_help`] classifies each flag as one value ([`ValueForm::Single`]), one comma list ([`ValueForm::Comma`]), one value per
//! flag ([`ValueForm::Repeated`]) or **not decidable** ([`ValueForm::Unclear`]); [`policy`] turns that into what a route does with
//! the cards it was asked for. A help that names devices/a list but not the form is [`Policy::Unclear`], and Plinth then does not
//! name several cards: it is never turned into a "multi-GPU" claim. A build that cannot be asked is [`Help::Asked(None)`], which
//! is an unknown, never a "no".
//!
//! A `--help` is not the whole truth about a build: Strata `0.1.77` accepts `--layer-split auto` and never prints the flag, so a
//! real two-card start of that GGUF route needs a **probe** of the build beside the help ([`read_split_in`]). The probe runs the build
//! with the smallest argument set that reaches the split parser (`--serve --layer-split bogus`), which loads no model and starts no
//! server: the grammar line it prints for the bad value is the yes, and `unknown argument: --layer-split` is the no. The answer is
//! cached per build like the help answer, so a start asks once and a preview reads what the start wrote down.
//!
//! The parser is pinned by real help text: `tests` below carries the output of llama.cpp `b12977`
//! (`llama-server --help`, CPU x64 release), Strata `0.1.56` (`strata.exe --help`), PolyStrata `0.1.66`
//! (`strata-poly.exe --help`) and the shapes of Plinth's own Go and native routes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

/// How a flag takes its value(s), read from the help's own line for that flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueForm {
    /// One value in one argument (`--device N`, `--main-gpu INDEX`).
    Single,
    /// One value in one argument, several values in it separated by commas (`--device <dev1,dev2,..>`, `--gpu LIST`).
    Comma,
    /// The flag may be given once per value (`--split-device 0 --split-device 1`).
    Repeated,
    /// The help names a list of devices/a list of numbers but does not show how several values are given. Plinth does not guess:
    /// this form is treated as "several values cannot be passed with confidence".
    Unclear,
}

impl ValueForm {
    /// Whether several values can be passed in the way this form documents.
    pub fn takes_several(self) -> bool {
        matches!(self, ValueForm::Comma | ValueForm::Repeated)
    }
}

/// How `--layer-split`'s value spreads the model over several cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Split {
    /// The help documents `auto`: the engine spreads over the cards it sees. Plinth may pass `--layer-split auto`.
    Auto,
    /// The flag exists, but its automatic form is not documented: Plinth does not pass it.
    Present,
}

/// What an engine's `--help` documents, for the flags that decide how many cards a launch uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HelpFlags {
    /// `--device` (llama.cpp `-dev`, the native route `strata-q4-lite`), with the form of its value.
    pub device: Option<ValueForm>,
    /// `--gpu` (Strata's GGUF route `--gpu LIST`, the Go route's `--gpu int`), with the form of its value.
    pub gpu: Option<ValueForm>,
    /// `--layer-split`, and whether `auto` is documented.
    pub layer_split: Option<Split>,
    /// `--split-device`, with the form of its value.
    pub split_device: Option<ValueForm>,
    /// `--tensor-split`, with the form of its value.
    pub tensor_split: Option<ValueForm>,
    /// `--list-devices` exists: the build can list the devices a `--device` names.
    pub list_devices: bool,
    /// `--rope-scaling` is documented by this build (issue #279).
    pub rope_scaling: bool,
    /// `--yarn-orig-ctx` is documented by this build.
    pub yarn_orig_ctx: bool,
    /// `--rope-freq-scale` is documented by this build.
    pub rope_freq_scale: bool,
}

impl HelpFlags {
    /// The engine documents a way to name several devices (a list flag, or the split pair).
    pub fn names_several_devices(&self) -> bool {
        self.device.is_some_and(ValueForm::takes_several)
            || self.gpu.is_some_and(ValueForm::takes_several)
            || (self.layer_split.is_some() && self.split_device.is_some_and(ValueForm::takes_several))
            || (self.layer_split.is_some() && self.tensor_split.is_some_and(ValueForm::takes_several))
    }
}

/// The flags whose documented form decides the cards, in the order a line that names several of them is read.
const WANTED: [&str; 10] = [
    "--device",
    "--gpu",
    "--layer-split",
    "--split-device",
    "--tensor-split",
    "--main-gpu",
    "--list-devices",
    "--rope-scaling",
    "--yarn-orig-ctx",
    "--rope-freq-scale",
];

/// Reads the flags an engine's help text documents (see [`read_help`] for the file).
///
/// A "flag line" is a line whose flag column starts with a flag: the first token is a flag or an alias (`-dev,`), and the wanted
/// flag follows it before any description word. A flag merely *mentioned* inside another flag's description
/// (`--trim-stage-weights  an explicit --layer-split: ...`) is not documented by that line and is not read as one.
///
/// The value is what follows the flag up to the first run of two or more spaces (every engine Plinth pins separates the value from
/// its description that way), and the rest of the line is the description. Both are read: a placeholder can show the list
/// (`<dev1,dev2,..>`, `LIST`), and a description can say it ("comma-separated ... ids").
pub fn parse_help(text: &str) -> HelpFlags {
    let mut flags = HelpFlags::default();
    let lines: Vec<&str> = text.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let Some((name, rest)) = flag_on(line) else { continue };
        let (value, mut desc) = value_and_desc(rest);
        // a help wraps a long description onto indented lines that are not flags: they are part of this flag's description, and a
        // form ("comma-separated", "auto") often sits there rather than on the first line
        for next in lines.iter().skip(i + 1).take(6) {
            if next.trim().is_empty() || !next.starts_with(' ') || flag_on(next).is_some() {
                break;
            }
            desc.push(' ');
            desc.push_str(next.trim());
        }
        match name {
            "--list-devices" => flags.list_devices = true,
            "--rope-scaling" => flags.rope_scaling = true,
            "--yarn-orig-ctx" => flags.yarn_orig_ctx = true,
            "--rope-freq-scale" => flags.rope_freq_scale = true,
            "--device" => flags.device = Some(form_of(&value, &desc)),
            "--gpu" => flags.gpu = Some(form_of(&value, &desc)),
            "--layer-split" => flags.layer_split = Some(split_of(&value, &desc)),
            "--split-device" => flags.split_device = Some(form_of(&value, &desc)),
            "--tensor-split" => flags.tensor_split = Some(form_of(&value, &desc)),
            // `--main-gpu` takes one card by definition; it is read only so that a help naming it is not mistaken for a list.
            "--main-gpu" => {}
            _ => {}
        }
    }
    flags
}

/// The first flag of [`WANTED`] a line documents, and the text after it. A wanted flag inside another flag's description is not
/// this line's flag: everything before it must be flag tokens (the flag column), never description words.
fn flag_on(line: &str) -> Option<(&'static str, &str)> {
    let start = line.len() - line.trim_start().len();
    let body = &line[start..];
    let bytes = body.as_bytes();
    let mut best: Option<(usize, &'static str)> = None;
    for want in WANTED {
        let mut from = 0;
        while let Some(at) = body[from..].find(want) {
            let at = from + at;
            if !in_flag_column(&body[..at]) {
                from = at + want.len();
                continue;
            }
            let end = at + want.len();
            // the whole flag: not a prefix of a longer one (`--devices`, `--gpu-only-full`), and not inside a word
            let whole = bytes.get(end).is_none_or(|c| !(*c as char).is_ascii_alphanumeric() && *c != b'-' && *c != b'_');
            let start_ok = at == 0 || !(bytes[at - 1] as char).is_ascii_alphanumeric();
            if whole && start_ok && best.is_none_or(|(b, _)| at < b) {
                best = Some((at, want));
                break;
            }
            from = end;
        }
    }
    best.map(|(at, want)| (want, &body[at + want.len()..]))
}

/// Whether the text before a flag is still the line's flag column: whitespace and flag tokens only (`-dev,`, `-ts,`, `--device`).
/// "an explicit " before `--layer-split` is a description, so that occurrence is not a documented flag.
fn in_flag_column(before: &str) -> bool {
    before.split_whitespace().all(|tok| tok.starts_with('-'))
}

/// The value placeholder and the description of a flag line: split at the first run of two or more spaces.
fn value_and_desc(rest: &str) -> (String, String) {
    let rest = rest.trim_start();
    match rest.find("  ") {
        Some(at) => (rest[..at].trim().to_string(), rest[at..].trim().to_string()),
        None => (rest.trim().to_string(), String::new()),
    }
}

/// Whether the description names several cards at all (see [`form_of`]).
fn names_several_cards(desc: &str) -> bool {
    let d = desc.to_ascii_lowercase();
    d.contains("comma-separated")
        || d.contains("comma separated")
        || d.contains(" comma ")
        || d.contains("ids")
        || d.contains("list of")
        || d.contains("devices")
        || d.contains("indices")
}

/// Whether the description says the flag takes one value.
fn names_one_card(desc: &str) -> bool {
    let d = desc.to_ascii_lowercase();
    d.contains("index")
        || d.contains("the graphics card")
        || d.contains("the card to use")
        || d.contains("one card")
        || d.contains("single")
        || d.contains("(default: 0)")
}

/// The form of one flag's value, from its placeholder and its description.
///
/// The placeholder decides when it shows the form (`<dev1,dev2,..>`, `[0,1]`, `0,1`, `LIST`). Otherwise the description does: an
/// explicit "comma-separated" is a comma list; "may be repeated" is one flag per value; a singular ("the graphics card to use",
/// "(default: 0)") is one value; and a description that merely mentions devices, ids or a list without the form is **unclear**,
/// which Plinth treats as "several values cannot be passed with confidence" rather than as a multi-GPU yes.
pub fn form_of(value: &str, desc: &str) -> ValueForm {
    let v = value.to_ascii_lowercase();
    let d = desc.to_ascii_lowercase();
    // the placeholder shows more than one value in one argument
    let placeholder_list = v.contains(',') || (v.contains('[') && v.contains(']')) || v.split_whitespace().any(|w| w == "list");
    let comma_words = d.contains("comma-separated") || d.contains("comma separated") || d.contains("comma list") || d.contains("as a list");
    // an example in the description ("for example 0,1 or 1,0,2") is the form too; "as 20 or 20,30" is not read here (that flag's
    // value is a split, not a device list)
    let comma_example = d.as_bytes().windows(3).any(|w| w[0].is_ascii_digit() && w[1] == b',' && w[2].is_ascii_digit());
    if placeholder_list || comma_words || comma_example {
        return ValueForm::Comma;
    }
    if d.contains("may be repeated") || d.contains("repeat the flag") || d.contains("once per") || d.contains("more than once") {
        return ValueForm::Repeated;
    }
    if names_one_card(desc) {
        return ValueForm::Single;
    }
    if names_several_cards(desc) {
        // "device ids to spread the layers over", with no example and no form: cannot be decided
        return ValueForm::Unclear;
    }
    if value.trim().is_empty() {
        return ValueForm::Unclear;
    }
    ValueForm::Single
}

/// Whether `--layer-split` documents `auto` (which spreads the model over the cards the engine sees).
fn split_of(value: &str, desc: &str) -> Split {
    let v = value.to_ascii_lowercase();
    let d = desc.to_ascii_lowercase();
    if v.split_whitespace().any(|w| w == "auto") || v.contains("auto|") || d.contains("auto") {
        Split::Auto
    } else {
        Split::Present
    }
}

/// What this call knows about the engine's own `--help`.
///
/// A real start asks the build ([`read_help`]); a preview runs nothing, so it decides from what is already known and its note says
/// what a real start would do. Keeping the two apart is what lets a note be true in both, instead of a preview claiming the engine
/// cannot be asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Help<'a> {
    /// A real start asked the build. `None` means it did not answer.
    Asked(Option<&'a HelpFlags>),
    /// Nothing was run (a preview, a dry run).
    NotRun,
}

impl<'a> Help<'a> {
    /// The flags, when the build answered.
    pub fn flags(self) -> Option<&'a HelpFlags> {
        match self {
            Help::Asked(Some(h)) => Some(h),
            _ => None,
        }
    }
}

/// Which route's device rules are being read. The routes differ in what they can name, not only in the flag's spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// llama.cpp (`llama-server`): `--device CUDA0,CUDA1`, matched to the probed cards by `--list-devices`.
    LlamaCpp,
    /// Strata's GGUF route (`strata.exe`): `--gpu LIST`, or the split flags of the Go route.
    StrataGguf,
    /// The native `.strata` route (`strata-q4-lite.exe`): one `--device N`.
    StrataNative,
    /// PolyStrata (`strata-poly.exe`): no device list; `--layer-split auto` spreads over every CUDA device the process sees.
    PolyStrata,
    /// Basalt (`basalt.exe`): one card in the run config's `"gpu"`.
    Basalt,
}

/// What a route does with the cards it was asked for, read from the build's own help.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Policy {
    /// The build takes a list of device numbers in this flag (a comma list or the flag once per value). `enable` is passed
    /// before the flag (Strata's Go route needs `--layer-split auto` with `--split-device`).
    DeviceList { flag: &'static str, enable: &'static [&'static str] },
    /// The build takes one device number, once per flag.
    RepeatedDevice { flag: &'static str },
    /// The build takes one device number, and one only.
    OneDevice { flag: &'static str },
    /// The build documents a list of cards but nothing that spreads the model over them: the list says which cards the engine may
    /// see, and the model stays on one of them. `--gpu 0,1` on Strata `0.1.77` ran on card 0 alone (its log named GPU 0 and card
    /// 1 stayed at its baseline for the whole run), so a list is **not** proof of a split.
    ListSelectsOne { flag: &'static str },
    /// The build spreads over every device it sees once `enable` is added, and cannot be limited to a chosen subset.
    SpreadsAll { enable: &'static [&'static str] },
    /// The build spreads by weight over the devices named: `--layer-split auto` plus `--tensor-split`, weighted by video memory.
    TensorSplit,
    /// The help names devices but not how several are given: Plinth does not name several cards.
    Unclear { why: String },
    /// The build documents no device flag: it picks the cards itself, and Plinth cannot tell which.
    ChoosesItself,
    /// The build could not be asked: unknown, never a "no".
    Unknown,
}

impl Policy {
    /// The flag (or config key) this policy names, for a note.
    pub fn flag(&self) -> Option<&'static str> {
        match self {
            Policy::DeviceList { flag, .. } | Policy::RepeatedDevice { flag } | Policy::OneDevice { flag } | Policy::ListSelectsOne { flag } => Some(flag),
            _ => None,
        }
    }
}

/// The policy of one route from what its help documents.
///
/// The order each route tries its flags in is the order it needs them: a list flag that names devices beats a flag that spreads
/// blindly; the split pair is the Go route's way; and only a route that documents nothing that names a device is one that picks
/// its own cards ([`Policy::ChoosesItself`]) or spreads over all of them ([`Policy::SpreadsAll`], PolyStrata).
pub fn policy(route: Route, help: Help<'_>) -> Policy {
    if route == Route::Basalt {
        // Basalt's run config names one card in "gpu": no help is needed to know it takes one.
        return Policy::OneDevice { flag: "gpu" };
    }
    let Some(h) = help.flags() else { return Policy::Unknown };
    let form_of_list = |flag: &'static str, form: ValueForm, enable: &'static [&'static str]| match form {
        ValueForm::Comma => Policy::DeviceList { flag, enable },
        ValueForm::Repeated => Policy::RepeatedDevice { flag },
        ValueForm::Single => Policy::OneDevice { flag },
        ValueForm::Unclear => Policy::Unclear {
            why: format!("its `{flag}` is documented as taking a list of devices, but not how several are given (a comma list or the flag repeated)"),
        },
    };
    match route {
        Route::LlamaCpp => h.device.map_or(Policy::ChoosesItself, |f| form_of_list("--device", f, &[])),
        Route::StrataNative => h.device.map_or(Policy::ChoosesItself, |f| form_of_list("--device", f, &[])),
        Route::StrataGguf => {
            // The real 0.1.77 GGUF engine documents `--gpu LIST` (comma-separated PCI indices) and nothing that spreads the model:
            // a real launch with `--gpu 0,1` ran on card 0 alone (its log named GPU 0 and card 1 stayed at baseline), and with one
            // card the context was the single-card 1536 instead of the 560128 sized for two. So a list flag only *selects* the cards
            // this build may see; only a documented split flag spreads the model over them.
            if let Some(f) = h.gpu.filter(|f| f.takes_several()) {
                return match (h.layer_split, f) {
                    (Some(Split::Auto), ValueForm::Comma) => Policy::DeviceList { flag: "--gpu", enable: &["--layer-split", "auto"] },
                    _ => Policy::ListSelectsOne { flag: "--gpu" },
                };
            }
            if let Some(f) = h.device.filter(|f| f.takes_several()) {
                return form_of_list("--device", f, &[]);
            }
            // the Go route's pair
            if h.layer_split.is_some() && h.split_device.is_some_and(ValueForm::takes_several) {
                return match h.split_device {
                    Some(ValueForm::Comma) => Policy::DeviceList { flag: "--split-device", enable: &["--layer-split", "auto"] },
                    Some(ValueForm::Repeated) => Policy::RepeatedDevice { flag: "--split-device" },
                    _ => Policy::Unclear { why: "its `--split-device` is documented without the form of its value".into() },
                };
            }
            if h.layer_split.is_some() && h.tensor_split.is_some_and(ValueForm::takes_several) {
                return Policy::TensorSplit;
            }
            if h.split_device == Some(ValueForm::Unclear) || h.tensor_split == Some(ValueForm::Unclear) {
                return Policy::Unclear {
                    why: "its `--split-device`/`--tensor-split` are documented without the form of their values".into(),
                };
            }
            // one card at a time: whichever flag the help documents for that
            if let Some(f) = h.gpu.or(h.device) {
                return form_of_list(if h.gpu.is_some() { "--gpu" } else { "--device" }, f, &[]);
            }
            Policy::ChoosesItself
        }
        Route::PolyStrata => {
            if let Some(f) = h.device {
                return form_of_list("--device", f, &[]);
            }
            if h.layer_split == Some(Split::Auto) {
                return Policy::SpreadsAll { enable: &["--layer-split", "auto"] };
            }
            Policy::ChoosesItself
        }
        Route::Basalt => unreachable!("answered above"),
    }
}

/// What a launch's device arguments are, and the sentences a plan shows about them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceArgs {
    pub args: Vec<String>,
    /// Why these arguments, or `None` when there was nothing to decide (one card, the usual case).
    pub note: Option<String>,
}

impl DeviceArgs {
    pub fn none() -> DeviceArgs {
        DeviceArgs::default()
    }

    /// `--flag a,b` or `--flag a --flag b`, as the help documents it, with `enable` in front.
    pub fn list(flag: &str, enable: &[&str], values: &[String], form: ValueForm) -> DeviceArgs {
        let mut args: Vec<String> = enable.iter().map(|s| (*s).to_string()).collect();
        match form {
            ValueForm::Comma => {
                args.push(flag.to_string());
                args.push(values.join(","));
            }
            _ => {
                for v in values {
                    args.push(flag.to_string());
                    args.push(v.clone());
                }
            }
        }
        DeviceArgs { args, note: None }
    }

    /// `--flag n`.
    pub fn one(flag: &str, value: &str) -> DeviceArgs {
        DeviceArgs { args: vec![flag.to_string(), value.to_string()], note: None }
    }

    /// This answer with a sentence appended (or set).
    pub fn with_note(mut self, note: Option<String>) -> DeviceArgs {
        self.note = match (self.note, note) {
            (Some(a), Some(b)) => Some(format!("{a} {b}")),
            (Some(a), None) => Some(a),
            (None, b) => b,
        };
        self
    }
}

/// "card 0 (16303 MiB) + card 1 (24576 MiB)", for a plan's note.
pub fn cards_note(cards: &[usize], weights: &[u64]) -> String {
    cards
        .iter()
        .enumerate()
        .map(|(i, c)| match weights.get(i) {
            Some(w) if *w > 0 => format!("card {c}, {w} MiB"),
            _ => format!("card {c}"),
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

/// The device flags a person put in their own extra arguments, which take precedence over the ones Plinth generates.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UserArgs {
    /// The flags found, as written (`--gpu`, `--device`, `-sm`, ...), in order.
    pub flags: Vec<String>,
    /// The values written for a device-list flag (`--gpu 0,1` → `Some(["0","1"])`), when the person named cards themselves.
    pub cards: Option<Vec<String>>,
    /// The person's own arguments also name a spread (`--layer-split`, `--split-mode`, `--tensor-split`): they must not be
    /// combined with Plinth's own.
    pub spread: bool,
}

/// The device flags among the person's own extra arguments.
///
/// The generated flags are dropped when the person names a device (their arguments win, and adding both would let the engine see
/// two answers), and the plan says which flag it was. `-sm`/`-mg`/`-ts`/`--tensor-split`/`--layer-split`/`--split-device`/`-ngl`
/// and `--n-gpu-layers` are read as a spread/offload choice for the same reason.
pub fn user_device_args(extra: &[String]) -> UserArgs {
    const DEVICE: [&str; 6] = ["--device", "-dev", "--gpu", "-gpu", "--split-device", "--main-gpu"];
    const SPREAD: [&str; 8] =
        ["--layer-split", "--split-mode", "-sm", "--tensor-split", "-ts", "-mg", "--n-gpu-layers", "-ngl"];
    let mut out = UserArgs::default();
    let mut i = 0usize;
    while i < extra.len() {
        let arg = &extra[i];
        let (name, value) = match arg.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (arg.as_str(), extra.get(i + 1).filter(|v| !v.starts_with('-')).cloned()),
        };
        let known = DEVICE.iter().find(|f| **f == name).copied();
        if let Some(flag) = known {
            out.flags.push(flag.to_string());
            if value.is_some() {
                i += 1;
            }
            // only a flag documented to take a list can name several cards; a single number is the person's choice of one
            let v = value.unwrap_or_default();
            let parts: Vec<String> = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            if !parts.is_empty() {
                out.cards = Some(parts);
            }
        } else if let Some(flag) = SPREAD.iter().find(|f| **f == name).copied() {
            out.flags.push(flag.to_string());
            out.spread = true;
            if value.is_some() {
                i += 1;
            }
        }
        i += 1;
    }
    out
}

/// The sentence a plan shows when the person's own arguments decided the cards.
pub fn user_args_note(args: &UserArgs) -> Option<String> {
    if args.flags.is_empty() {
        return None;
    }
    Some(format!(
        "Your own extra arguments name the graphics cards ({}), and they are passed last: Plinth adds no device or split flag of its own, so whatever the engine makes of {} is what runs.",
        args.flags.join(", "),
        args.flags.join(", ")
    ))
}

/// Whether the person's arguments name the spread their own way (`--layer-split`, `--split-mode`, `--tensor-split`, ...).
pub fn user_args_conflict(args: &UserArgs) -> Option<String> {
    args.spread.then(|| {
        format!(
            "Your extra arguments also decide how the model is spread over the cards ({}), and they are passed last: Plinth's own spread flags are left out so the engine reads one answer, not two.",
            args.flags.join(", ")
        )
    })
}

type Key = (PathBuf, u64, Option<SystemTime>);

/// The answer a build's own `--help` gave, written down inside the build's library folder so that a **preview** can show the launch a
/// start would make without starting a program. Written once per executable file (its path, size and modification time are part of
/// the answer), and ignored when any of them has changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Answer {
    /// The executable the answer was read from.
    exe: PathBuf,
    /// Its size when it was asked.
    bytes: u64,
    /// Nanoseconds since the Unix epoch, as the file's own metadata reports it (0 when the platform does not say).
    modified_ns: u64,
    flags: HelpFlags,
}

fn modified_ns(meta: &std::fs::Metadata) -> u64 {
    meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos().min(u128::from(u64::MAX)) as u64)
}

/// `<build dir>/plinth-gpu-help-<exe file name>.json`, with the file name made safe for the filesystem.
fn answer_path(build_dir: &Path, exe: &Path) -> PathBuf {
    let name: String = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    build_dir.join(format!("plinth-gpu-help-{name}.json"))
}

/// What a start already read from this build's `--help`, when one has: never runs the engine. A preview, and a plan's note, use this
/// so that they decide from what is known without starting a program. The answer is looked for in this process first, then in the
/// build's library folder (see [`Answer`]).
pub fn known_help_in(build_dir: &Path, exe: &Path) -> Option<HelpFlags> {
    let meta = std::fs::metadata(exe).ok()?;
    let key: Key = (exe.to_path_buf(), meta.len(), meta.modified().ok());
    if let Some(v) = cache().lock().unwrap().get(&key) {
        return Some(*v);
    }
    let text = std::fs::read_to_string(answer_path(build_dir, exe)).ok()?;
    let a: Answer = serde_json::from_str(&text).ok()?;
    if a.exe != exe || a.bytes != meta.len() || a.modified_ns != modified_ns(&meta) {
        return None;
    }
    cache().lock().unwrap().insert(key, a.flags);
    Some(a.flags)
}

/// [`known_help_in`] with the answer looked for beside the executable (a test's build, or a caller with no library folder at hand).
pub fn known_help(exe: &Path) -> Option<HelpFlags> {
    exe.parent().and_then(|dir| known_help_in(dir, exe))
}

/// Test-only: remember what a build's `--help` says, so a test can drive the adapters' plans without running an engine. The file
/// must exist (the cache is keyed by its path, size and modification time, exactly like a real answer).
#[cfg(test)]
pub(crate) fn remember_help(exe: &Path, flags: HelpFlags) {
    if let Ok(meta) = std::fs::metadata(exe) {
        cache().lock().unwrap().insert((exe.to_path_buf(), meta.len(), meta.modified().ok()), flags);
    }
}

fn cache() -> &'static Mutex<HashMap<Key, HelpFlags>> {
    static C: std::sync::OnceLock<Mutex<HashMap<Key, HelpFlags>>> = std::sync::OnceLock::new();
    C.get_or_init(Default::default)
}

/// Records a `--help` answer read through a [`crate::contract::ProbeRunner`], so that the preview path
/// (which runs nothing) can use it. The answer is also written into the build folder; a read-only build
/// folder only means the next process asks again.
pub(crate) fn remember_help_answer(build_dir: &Path, exe: &Path, flags: HelpFlags) {
    if let Ok(meta) = std::fs::metadata(exe) {
        cache().lock().unwrap().insert((exe.to_path_buf(), meta.len(), meta.modified().ok()), flags);
        let answer = Answer { exe: exe.to_path_buf(), bytes: meta.len(), modified_ns: modified_ns(&meta), flags };
        if let Ok(text) = serde_json::to_string(&answer) {
            let _ = std::fs::write(answer_path(build_dir, exe), text);
        }
    }
}

/// Runs `<exe> --help` (a fraction of a second; no model is loaded) and reads the flags it documents, writing the answer into the
/// build's folder for a later preview.
///
/// `None` when the engine did not start, printed nothing, timed out, or failed without documenting any flags. Leave that unknown
/// uncached so a start can retry after a missing library is restored. A good answer is remembered per file (path, size, modification
/// time), so a start asks once per build.
pub fn read_help_in(build_dir: &Path, exe: &Path) -> Option<HelpFlags> {
    if let Some(v) = known_help_in(build_dir, exe) {
        return Some(v);
    }
    let (text, ok) = ask(exe, &["--help"], Duration::from_secs(30))?;
    let flags = parse_help(&text);
    // Like the workbench bridge, accept builds that print real help and exit non-zero, but skip loader diagnostics.
    if !ok && flags == HelpFlags::default() {
        return None;
    }
    remember_help_answer(build_dir, exe, flags);
    Some(flags)
}

/// [`read_help_in`] with the answer written beside the executable (a build with no library folder at hand).
pub fn read_help(exe: &Path) -> Option<HelpFlags> {
    read_help_in(exe.parent().unwrap_or(Path::new(".")), exe)
}

/// Runs `exe` with `args` from its own folder and returns both streams joined and whether it exited successfully.
/// `None` when it did not start, printed nothing, or did not answer in `timeout`.
fn ask(exe: &Path, args: &[&str], timeout: Duration) -> Option<(String, bool)> {
    plinth_runtime::dialogs::no_system_error_dialogs();
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    // On Linux the engine's libraries sit beside it, not on the loader's path.
    if !cfg!(windows) {
        if let Some(dir) = exe.parent() {
            let mut dirs = vec![dir.to_path_buf()];
            if let Some(have) = std::env::var_os("LD_LIBRARY_PATH") {
                dirs.extend(std::env::split_paths(&have));
            }
            if let Ok(v) = std::env::join_paths(dirs) {
                cmd.env("LD_LIBRARY_PATH", v);
            }
        }
    }
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().ok()?;
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut s = String::new();
        if let Some(o) = out.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        if let Some(e) = err.as_mut() {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    let t0 = std::time::Instant::now();
    let ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if t0.elapsed() < timeout => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Err(_) => return None,
        }
    };
    let text = reader.join().unwrap_or_default();
    (!text.trim().is_empty()).then_some((text, ok))
}

/// The arguments of the split probe: the smallest set that reaches Strata's `--layer-split` parser. `--serve` is the flag the
/// split needs (the build's own grammar says so), and `bogus` is a value no build accepts, so the parser answers and the program
/// stops in argument validation: **no model is loaded and no server starts**. `auto` is what a launch passes, and the grammar line
/// the build prints for the bad value lists it, so the probe proves both the flag and its automatic form.
const SPLIT_PROBE: [&str; 3] = ["--serve", "--layer-split", "bogus"];

/// What a build answered to [`SPLIT_PROBE`]: `Some(true)` when it takes `--layer-split` (and with it `auto`), `Some(false)` when it
/// says it does not know the flag, and `None` when the answer was neither (an unknown, never a "no").
///
/// The yes is the flag's own grammar line (`strata generate: --layer-split K[,K2..]|auto needs --serve, ...`), which a build prints
/// for a value it does not accept, or one of the split lines it prints when it built a placement (`layer split across 2 GPUs: CUDA0,
/// then CUDA1 (split auto)`, `--layer-split auto: one GPU visible, so no split`). The no is the build's own words for a flag it does
/// not have (`unknown argument: --layer-split`, `unknown option --layer-split`). Any other unknown argument (an older build that
/// does not even know `--serve`) is not a no about `--layer-split`, so it stays unknown.
pub fn split_answer(text: &str) -> Option<bool> {
    let lower = text.to_ascii_lowercase();
    let unknown_flag = lower.lines().any(|l| {
        (l.contains("unknown argument") || l.contains("unknown option") || l.contains("unrecognized")) && l.contains("--layer-split")
    });
    if unknown_flag {
        return Some(false);
    }
    if lower.contains("--layer-split k[,k2..]|auto") || lower.contains("layer split across") || lower.contains("--layer-split auto:") {
        return Some(true);
    }
    None
}

/// The split probe's answer for one build, written down inside the build's library folder so that a **preview** can show the launch a
/// start would make without running an engine (`plinth-gpu-split-<exe file name>.json`). Written once per executable file (its path,
/// size and modification time are part of the answer), and ignored when any of them has changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SplitAnswer {
    exe: PathBuf,
    bytes: u64,
    modified_ns: u64,
    /// The build takes `--layer-split`. Only a real answer is written: "could not be asked" is not a fact of the build.
    supported: bool,
}

/// `<build dir>/plinth-gpu-split-<exe file name>.json`, with the file name made safe for the filesystem.
fn split_answer_path(build_dir: &Path, exe: &Path) -> PathBuf {
    let name: String = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    build_dir.join(format!("plinth-gpu-split-{name}.json"))
}

/// What a start already asked this build about `--layer-split`, when one has: never runs the engine. A preview uses this so that its
/// command line is the launch's. The answer is looked for in this process first, then in the build's library folder.
pub fn known_split_in(build_dir: &Path, exe: &Path) -> Option<bool> {
    let meta = std::fs::metadata(exe).ok()?;
    let key: Key = (exe.to_path_buf(), meta.len(), meta.modified().ok());
    if let Some(v) = split_cache().lock().unwrap().get(&key) {
        return Some(*v);
    }
    let text = std::fs::read_to_string(split_answer_path(build_dir, exe)).ok()?;
    let a: SplitAnswer = serde_json::from_str(&text).ok()?;
    if a.exe != exe || a.bytes != meta.len() || a.modified_ns != modified_ns(&meta) {
        return None;
    }
    split_cache().lock().unwrap().insert(key, a.supported);
    Some(a.supported)
}

/// [`known_split_in`] with the answer looked for beside the executable (a test's build, or a caller with no library folder at hand).
pub fn known_split(exe: &Path) -> Option<bool> {
    exe.parent().and_then(|dir| known_split_in(dir, exe))
}

/// Runs [`SPLIT_PROBE`] (a fraction of a second; no model, no server) and writes the answer into the build's folder for a later
/// preview. `None` when the build could not be asked — an unknown, never a "no". A real answer is remembered per file (path, size,
/// modification time), so a start asks once per build.
pub fn read_split_in(build_dir: &Path, exe: &Path) -> Option<bool> {
    let meta = std::fs::metadata(exe).ok()?;
    if let Some(v) = known_split_in(build_dir, exe) {
        return Some(v);
    }
    let key: Key = (exe.to_path_buf(), meta.len(), meta.modified().ok());
    // This probe deliberately passes a bogus value and reads the error's grammar.
    let (text, _) = ask(exe, &SPLIT_PROBE, Duration::from_secs(30))?;
    let supported = split_answer(&text)?;
    split_cache().lock().unwrap().insert(key, supported);
    let answer = SplitAnswer { exe: exe.to_path_buf(), bytes: meta.len(), modified_ns: modified_ns(&meta), supported };
    if let Ok(text) = serde_json::to_string(&answer) {
        // best effort: a build folder that cannot be written (a read-only external install) only means the next preview asks again
        let _ = std::fs::write(split_answer_path(build_dir, exe), text);
    }
    Some(supported)
}

/// [`read_split_in`] with the answer written beside the executable (a build with no library folder at hand).
pub fn read_split(exe: &Path) -> Option<bool> {
    read_split_in(exe.parent().unwrap_or(Path::new(".")), exe)
}

/// Test-only: remember what a build's split probe answered, so a test can drive the adapters' plans without running an engine. The
/// file must exist (the cache is keyed by its path, size and modification time, exactly like a real answer).
#[cfg(test)]
pub(crate) fn remember_split(exe: &Path, supported: bool) {
    if let Ok(meta) = std::fs::metadata(exe) {
        split_cache().lock().unwrap().insert((exe.to_path_buf(), meta.len(), meta.modified().ok()), supported);
    }
}

fn split_cache() -> &'static Mutex<HashMap<Key, bool>> {
    static C: std::sync::OnceLock<Mutex<HashMap<Key, bool>>> = std::sync::OnceLock::new();
    C.get_or_init(Default::default)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Real output**, `llama-server --help` from llama.cpp `b12977` (`llama-b12977-bin-win-cpu-x64.zip`, downloaded from
    /// `github.com/ggml-org/llama.cpp/releases/download/b12977`, the nightly tag `v1.1.1` names). The lines a device decision reads.
    const LLAMA_CPP_HELP: &str = "\
----- common params -----
-h,    --help, --usage                  print usage and exit
-t,    --threads N                      number of CPU threads to use during generation (default: -1)
                                        (env: LLAMA_ARG_THREADS)
-b,    --batch-size N                   logical maximum batch size (default: 2048)
-dev,  --device <dev1,dev2,..>          comma-separated list of devices to use for offloading (none = don't
                                        offload)
                                        use --list-devices to see a list of available devices
                                        (env: LLAMA_ARG_DEVICE)
--list-devices                          print list of available devices and exit
--numa distribute                       how to distribute the model on multiple NUMA nodes
                                        (default: distribute)
-ts,   --tensor-split N0,N1,N2,...      fraction of the model to offload to each GPU, comma-separated list of
                                        proportions, -ts doesn't work with RPC
-sm,   --split-mode {none,layer,row,tensor}
                                        how to split the model across multiple GPUs, one of:
                                        - none: use one GPU only
                                        - layer (default): split layers and KV across GPUs (pipelined)
                                        - row: split weight across GPUs by rows (parallelized)
                                        - tensor: split weights and KV across GPUs (parallelized,
                                        experimental)
-mg,   --main-gpu INDEX                 the GPU to use for the model (with split-mode = none), or for
                                        intermediate results and KV (with split-mode = row) (default: 0)
";

    /// **Real output**, `strata.exe --help` from Strata `0.1.56` (`BUILD.json`: commit `06698c674673`, CUDA 12.9), an NVIDIA
    /// CUDA 12 build of the GGUF route that was on this workstation in `%TEMP%\\strata0156` after a release check.
    const STRATA_GGUF_HELP: &str = "\
strata generate --pack DIR --tokens \"1,2,3\" [options]

  --pack DIR           the pack directory (default pack/full)
  --tokens LIST        the prompt as comma-separated token IDS (required)
  --gpu LIST           run on these GPUs, comma-separated nvidia-smi/PCI indices (default: every
                       visible one); sets CUDA_VISIBLE_DEVICES/CUDA_DEVICE_ORDER inside the engine,
                       so a caller never has to export environment variables
  --max-context N      KV/state capacity (default: 4096)
  --trim-stage-weights an explicit --layer-split: each GPU loads only its own layers' dense weights
  --expert-cache N     R4: keep N expert blobs resident in VRAM and compute their rows on the
                       GPU via `moe_hit_grouped_s2`.  DEFAULT 0.
  --peer-device N      a second GPU as an adaptive expert-cache tier (rows over P2P; it also
                       computes its experts' prompt rows).  Not with --layer-split or
                       --expert-cache-device1..3.  Default output unchanged without it.
";

    /// **Real output**, `strata-poly.exe --help` from PolyStrata `0.1.66` (`BUILD.json`: CUDA 13.0, `12b1aa6eb62bc3af`), found on
    /// this workstation in `%TEMP%\\polyeng` after a release check.
    const POLYSTRATA_HELP: &str = "\
usage: strata-poly --model FILE.gguf (--serve | --tokens ID,ID,... [--max-new N])
  --max-context N        tokens the attention caches hold (default: 8192)
  --threads N            CPU threads for the experts that are not in VRAM (default: 70% of the usable
                         CPUs; all of them in a container with a CPU quota)
  --layer-split S        the model's layers across the CUDA devices this process sees, in their
                         order: S is auto (by each card's free VRAM) or the first layer of each
                         later card, as 20 or 20,30 (default: the first card alone)
  --expert-gpu N         Inkling 2: CUDA device N holds the routed experts the first card has no room
                         for, as many as fit, and computes them for an answer's tokens; the CPU
                         takes the rest (default: none)
  --no-gpu-experts       keep every routed expert on the CPU
  --no-draft             do not run the block that guesses ahead
";

    /// The shape of Plinth's Go route help (the build documented in #142): a single `--gpu int`, and the split pair.
    const GO_ROUTE_HELP: &str = "\
Usage of strata:
  -m, --model string            the model file to read
      --gpu int                 CUDA device index to run on (default 0)
      --layer-split string      how the layers are split over the devices: none, layer, row or auto (default \"layer\")
      --split-device string     device ids to spread the layers over, for example 0,1 or 1,0,2
      --tensor-split string     fraction of the model per device, for example 0.6,0.4
      --kv string               cache type (fp16, int8)
";

    /// The shape of the native route's help: one card, no split flags.
    const NATIVE_HELP: &str = "\
usage: strata-q4-lite [options]
  --model PATH            the .strata pack
  --device N              the graphics card to use (default: 0)
  --kv TYPE               fp16|int8|q4_0
  --vram-reserve MIB      video memory kept free
";

    #[test]
    fn real_llama_cpp_help_names_a_comma_list_its_list_devices_and_a_single_main_gpu() {
        let h = parse_help(LLAMA_CPP_HELP);
        assert_eq!(h.device, Some(ValueForm::Comma), "`--device <dev1,dev2,..>` is a comma list: {h:?}");
        assert!(h.list_devices, "the build can list its devices: {h:?}");
        assert_eq!(h.tensor_split, Some(ValueForm::Comma), "`N0,N1,N2,...`: {h:?}");
        assert!(h.names_several_devices());
        // `--main-gpu INDEX` is one card; the policy must not read it as a device list
        assert_eq!(policy(Route::LlamaCpp, Help::Asked(Some(&h))), Policy::DeviceList { flag: "--device", enable: &[] });
    }

    #[test]
    fn real_strata_gguf_help_names_a_comma_list_in_gpu_and_not_in_a_description() {
        let h = parse_help(STRATA_GGUF_HELP);
        assert_eq!(h.gpu, Some(ValueForm::Comma), "`--gpu LIST ... comma-separated` is a comma list: {h:?}");
        assert_eq!(h.device, None, "this build documents no --device: {h:?}");
        assert_eq!(h.split_device, None, "and no --split-device: {h:?}");
        // `--trim-stage-weights  an explicit --layer-split: ...` is a description of another flag, not a documented --layer-split
        assert_eq!(h.layer_split, None, "a flag mentioned inside another flag's description is not documented: {h:?}");
        // 0.1.77 with `--gpu 0,1` ran on GPU 0 alone (see the dual-GPU acceptance): a list selects cards, it does not spread the
        // model, so the policy is one card and not a device-list claim
        assert_eq!(policy(Route::StrataGguf, Help::Asked(Some(&h))), Policy::ListSelectsOne { flag: "--gpu" });
        // a build that *does* document `--layer-split auto` alongside the list gets the list and the spread: the list selects, the
        // documented split spreads
        let split = parse_help("  --gpu LIST           run on these GPUs, comma-separated PCI indices
  --layer-split S      auto or a number of layers
");
        assert_eq!(policy(Route::StrataGguf, Help::Asked(Some(&split))), Policy::DeviceList { flag: "--gpu", enable: &["--layer-split", "auto"] });
    }

    #[test]
    fn real_polystrata_help_documents_only_the_layer_split_and_it_spreads_over_every_device_it_sees() {
        let h = parse_help(POLYSTRATA_HELP);
        assert_eq!(h.device, None, "PolyStrata takes no device list: {h:?}");
        assert_eq!(h.gpu, None, "and no --gpu: {h:?}");
        assert_eq!(h.layer_split, Some(Split::Auto), "`S is auto (by each card's free VRAM)`: {h:?}");
        assert_eq!(policy(Route::PolyStrata, Help::Asked(Some(&h))), Policy::SpreadsAll { enable: &["--layer-split", "auto"] });
    }

    #[test]
    fn the_go_route_help_names_a_single_gpu_and_a_comma_device_list_behind_a_layer_split() {
        let h = parse_help(GO_ROUTE_HELP);
        assert_eq!(h.gpu, Some(ValueForm::Single), "`--gpu int  CUDA device index to run on (default 0)`: {h:?}");
        assert_eq!(h.device, None, "this build has no --device: {h:?}");
        assert_eq!(h.split_device, Some(ValueForm::Comma), "`for example 0,1`: {h:?}");
        assert_eq!(h.tensor_split, Some(ValueForm::Comma), "{h:?}");
        assert_eq!(h.layer_split, Some(Split::Auto), "{h:?}");
        assert_eq!(policy(Route::StrataGguf, Help::Asked(Some(&h))), Policy::DeviceList { flag: "--split-device", enable: &["--layer-split", "auto"] });
    }

    #[test]
    fn a_native_help_whose_device_takes_one_number_is_one_card_and_takes_no_split_flag() {
        let h = parse_help(NATIVE_HELP);
        assert_eq!(h.device, Some(ValueForm::Single), "{h:?}");
        assert!(!h.names_several_devices());
        assert_eq!(policy(Route::StrataNative, Help::Asked(Some(&h))), Policy::OneDevice { flag: "--device" });
        // Basalt's config names one card whatever a help would say
        assert_eq!(policy(Route::Basalt, Help::NotRun), Policy::OneDevice { flag: "gpu" });
    }

    #[test]
    fn a_remembered_help_answer_is_read_back_for_the_same_file() {
        let t = tempfile::tempdir().unwrap();
        let exe = t.path().join("engine.exe");
        std::fs::write(&exe, b"engine").unwrap();
        assert_eq!(known_help(&exe), None, "nothing remembered yet");
        let flags = parse_help("  --device N  the graphics card to use (default: 0)
");
        remember_help(&exe, flags);
        assert_eq!(known_help(&exe), Some(flags), "the answer a test remembered is what a preview reads");
    }

    /// **Real output**, `strata.exe --serve --layer-split bogus` from Strata `0.1.77` (the accepted dual-GPU build): the flag is
    /// known, and the grammar it prints for a value it does not accept lists `auto` itself. No model, no card, exit 2.
    const SPLIT_GRAMMAR: &str = "strata generate: --layer-split K[,K2..]|auto needs --serve, rising K from 2, and one distinct GPU per K in
--split-device (1..1; or 0 with one K: the same GPU). K is the FIRST LAYER of each later GPU, not a count of
layers per card: \"24,36,42\" for 4 GPUs, not \"24,12,6,6\" (got \"bogus\")";

    #[test]
    fn a_build_that_takes_the_flag_says_so_in_its_own_grammar_and_a_build_that_does_not_says_unknown_argument() {
        assert_eq!(split_answer(SPLIT_GRAMMAR), Some(true), "the grammar line is the yes");
        // the split lines a build prints when it built a placement are a yes too (the single-device one is what a one-card PC shows)
        assert_eq!(split_answer("strata generate: layer split across 2 GPUs: CUDA0, then CUDA1 (split auto)\n"), Some(true));
        assert_eq!(split_answer("strata generate: --layer-split auto: one GPU visible, so no split\n"), Some(true));
        // the build's own words for a flag it does not have: the no
        assert_eq!(split_answer("strata generate: unknown argument: --layer-split\n"), Some(false));
        assert_eq!(split_answer("strata generate: unknown option: --layer-split \"auto\"\n"), Some(false));
        // a build that does not even know --serve is not a no about --layer-split: unknown, and the honest one-card launch follows
        assert_eq!(split_answer("strata generate: unknown argument: --serve\n"), None);
        // anything else it printed decides nothing
        assert_eq!(split_answer(""), None);
        assert_eq!(split_answer("strata generate: --pack is required\n"), None);
        // the 0.1.77 `--help`, which mentions `--layer-split` inside other flags' descriptions, is not a yes either: the probe reads
        // the build's answer, never its help text
        assert_eq!(split_answer(STRATA_GGUF_HELP), None);
    }

    #[test]
    fn the_split_answer_is_written_down_once_per_file_and_read_back_for_a_preview() {
        let t = tempfile::tempdir().unwrap();
        let exe = t.path().join("strata.exe");
        std::fs::write(&exe, b"strata").unwrap();
        assert_eq!(known_split(&exe), None, "nothing written down yet");
        // a start's answer, remembered in this process: a preview reads it without running the build
        remember_split(&exe, true);
        assert_eq!(known_split(&exe), Some(true));
        // the file a start writes is what another process (a preview) reads
        let other = t.path().join("strata-other.exe");
        std::fs::write(&other, b"strata").unwrap();
        let meta = std::fs::metadata(&other).unwrap();
        let answer = SplitAnswer { exe: other.clone(), bytes: meta.len(), modified_ns: modified_ns(&meta), supported: false };
        let path = split_answer_path(t.path(), &other);
        assert!(path.ends_with("plinth-gpu-split-strata-other.exe.json"), "{}", path.display());
        std::fs::write(&path, serde_json::to_string(&answer).unwrap()).unwrap();
        assert_eq!(known_split(&other), Some(false));
        // an answer for another size of the same name is another build: it is ignored
        let stale = t.path().join("strata-stale.exe");
        std::fs::write(&stale, b"strata").unwrap();
        let meta = std::fs::metadata(&stale).unwrap();
        let wrong = SplitAnswer { exe: stale.clone(), bytes: meta.len() + 1, modified_ns: modified_ns(&meta), supported: true };
        std::fs::write(split_answer_path(t.path(), &stale), serde_json::to_string(&wrong).unwrap()).unwrap();
        assert_eq!(known_split(&stale), None, "an answer for another size of the file is ignored");
    }

    #[test]
    fn a_flag_that_is_only_a_prefix_of_another_is_not_confused_with_it() {
        let h = parse_help("  --devices 0,1  the cards\n  --gpu-count 2   how many\n  --gpu-only-full  MEASURE\n");
        assert_eq!(h.device, None, "`--devices` is not `--device`: {h:?}");
        assert_eq!(h.gpu, None, "`--gpu-count` and `--gpu-only-full` are not `--gpu`: {h:?}");
    }

    #[test]
    fn a_help_that_names_no_graphics_flag_decides_nothing() {
        let h = parse_help("usage: engine\n  --model PATH  the model\n");
        assert_eq!(h, HelpFlags::default());
        assert_eq!(parse_help(""), HelpFlags::default());
        // and a route that documents nothing that names a card is one that picks its own
        assert_eq!(policy(Route::StrataGguf, Help::Asked(Some(&h))), Policy::ChoosesItself);
    }

    #[test]
    fn a_description_that_names_devices_without_the_form_is_unclear_and_not_multi_gpu() {
        // the class #142's parser got wrong: "ids", "devices" and "list" are not a form
        let h = parse_help("      --split-device string  device ids to spread the layers over\n");
        assert_eq!(h.split_device, Some(ValueForm::Unclear), "{h:?}");
        let p = policy(Route::StrataGguf, Help::Asked(Some(&h)));
        assert!(matches!(p, Policy::Unclear { .. }), "{p:?}");
        // the same words with an example are a comma list
        let h = parse_help("      --split-device string  device ids to spread the layers over, for example 0,1\n");
        assert_eq!(h.split_device, Some(ValueForm::Comma), "{h:?}");
        // a repeated flag says so
        let h = parse_help("      --device ID  the card to use; may be repeated for several cards\n");
        assert_eq!(h.device, Some(ValueForm::Repeated), "{h:?}");
        // a placeholder that shows a list is one, and a single index is one card
        assert_eq!(form_of("[0,1]", ""), ValueForm::Comma);
        assert_eq!(form_of("N", "the graphics card to use (default: 0)"), ValueForm::Single);
        assert_eq!(form_of("", ""), ValueForm::Unclear, "no placeholder at all is not a form");
    }

    #[test]
    fn a_build_that_was_not_asked_is_unknown_and_a_help_that_answered_no_is_chooses_itself() {
        assert_eq!(policy(Route::LlamaCpp, Help::Asked(None)), Policy::Unknown);
        assert_eq!(policy(Route::StrataNative, Help::NotRun), Policy::Unknown);
        let none = HelpFlags::default();
        assert_eq!(policy(Route::LlamaCpp, Help::Asked(Some(&none))), Policy::ChoosesItself);
        assert_eq!(policy(Route::PolyStrata, Help::Asked(Some(&none))), Policy::ChoosesItself);
    }

    #[test]
    fn device_arguments_keep_the_form_the_help_documented() {
        let comma = DeviceArgs::list("--gpu", &[], &["0".into(), "1".into()], ValueForm::Comma);
        assert_eq!(comma.args, ["--gpu", "0,1"]);
        let repeated = DeviceArgs::list("--device", &[], &["0".into(), "1".into()], ValueForm::Repeated);
        assert_eq!(repeated.args, ["--device", "0", "--device", "1"]);
        let enabled = DeviceArgs::list("--split-device", &["--layer-split", "auto"], &["0".into(), "1".into()], ValueForm::Comma);
        assert_eq!(enabled.args, ["--layer-split", "auto", "--split-device", "0,1"]);
        let one = DeviceArgs::one("--gpu", "1");
        assert_eq!(one.args, ["--gpu", "1"]);
        // the same flag twice: one value per flag is what "repeated" documents, and a help that takes one value gets one
        assert!(DeviceArgs::list("--device", &[], &["0".into()], ValueForm::Single).args == ["--device", "0"]);
    }

    #[test]
    fn the_persons_own_device_arguments_are_found_so_the_generated_ones_step_back() {
        // a person names the cards: Plinth's own flags are dropped, and the plan says so
        let a = user_device_args(&["--gpu".into(), "0,1".into()]);
        assert!(a.cards.is_some(), "{a:?}");
        assert_eq!(a.flags, ["--gpu"]);
        assert!(user_args_note(&a).unwrap().contains("passed last"));
        // one card named is still a person's choice
        let one = user_device_args(&["--device".into(), "CUDA1".into()]);
        assert!(one.cards.is_some(), "{one:?}");
        // and a spread decided by the person is a conflict, not a second answer
        let s = user_device_args(&["--layer-split".into(), "auto".into()]);
        assert!(s.spread && s.cards.is_none(), "{s:?}");
        assert!(user_args_conflict(&s).unwrap().contains("left out"));
        // an unrelated argument decides nothing
        assert_eq!(user_device_args(&["--seed".into(), "7".into()]), UserArgs::default());
        assert!(user_args_note(&UserArgs::default()).is_none());
    }
}
