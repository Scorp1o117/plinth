//! How a launch spreads a model over several graphics cards, and what the engine itself says it takes.
//!
//! Plinth used to decide this from the outside: one `--device <n>` (native `.strata`) and one `--gpu <n>` (Go route), the card
//! with the most memory, always. That is the conservative one-size-fits-all route the owner's rule of 2026-12-10 rules out: a PC
//! with two cards could not use the second one, and Plinth never even wrote `--layer-split auto`/`--split-device`, which the
//! Strata Go route documents.
//!
//! So the flags are read from the engine's own `--help`, once per build file, and only a flag that help documents is written.
//! Nothing here guesses what an engine takes: [`parse_help`] is a parser of the help text (pure, tested on several shapes), and a
//! build that cannot be asked, or whose help does not document the split flags, is started on one card with a plan note that says
//! so — never refused, and never silently single-card.
//!
//! Values keep the form the help documents: a comma list (`--split-device 0,1`) when the placeholder shows one, one flag per id
//! (`--split-device 0 --split-device 1`) when it shows a single id.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// How a flag takes several values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListForm {
    /// One value, the ids joined by commas: `--split-device 0,1`.
    Comma,
    /// The flag once per value: `--split-device 0 --split-device 1`.
    Repeated,
}

/// What an engine's `--help` documents, for the flags that decide how many cards a launch uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HelpFlags {
    /// `--device`, with the form of its value. `None`: this help does not document it.
    pub device: Option<ListForm>,
    /// `--layer-split` exists (Plinth passes `auto`: the engine decides how many layers go where).
    pub layer_split: bool,
    /// `--split-device`, with the form of its value.
    pub split_device: Option<ListForm>,
    /// `--tensor-split`, with the form of its value.
    pub tensor_split: Option<ListForm>,
    /// `--gpu` exists (the one-card flag of the GGUF route).
    pub gpu: bool,
}

impl HelpFlags {
    /// The engine documents the flags that spread layers over several cards by device.
    pub fn spreads_by_device(&self) -> bool {
        self.layer_split && self.split_device.is_some()
    }

    /// The engine documents the flags that spread the model by weight.
    pub fn spreads_by_tensor(&self) -> bool {
        self.layer_split && self.tensor_split.is_some()
    }
}

/// The flags help of one engine file, in the order the help documents them.
const WANTED: [&str; 5] = ["--device", "--gpu", "--layer-split", "--split-device", "--tensor-split"];

/// Reads the flags an engine's help text documents (see [`read_help`] for the file).
///
/// A "flag line" is a line that names the flag; the value is what follows it up to the first run of two or more spaces (the help
/// layouts of every engine Plinth pins separate the value from its description that way) or the end of the line. A value that shows
/// a comma, brackets or the words "list", "ids", "indices" or "devices" takes several values in one argument; every other value is
/// one value per flag.
pub fn parse_help(text: &str) -> HelpFlags {
    let mut flags = HelpFlags::default();
    for line in text.lines() {
        let Some((name, rest)) = flag_on(line) else { continue };
        let value = value_of(rest);
        let form = Some(list_form(&value));
        match name {
            "--device" => flags.device = form,
            "--gpu" => flags.gpu = true,
            "--layer-split" => flags.layer_split = true,
            "--split-device" => flags.split_device = form,
            "--tensor-split" => flags.tensor_split = form,
            _ => {}
        }
    }
    flags
}

/// The first flag of [`WANTED`] a line documents, and the text after it.
fn flag_on(line: &str) -> Option<(&'static str, &str)> {
    let bytes = line.as_bytes();
    let mut best: Option<(usize, &'static str)> = None;
    for want in WANTED {
        let mut from = 0;
        while let Some(at) = line[from..].find(want) {
            let at = from + at;
            let end = at + want.len();
            // the whole flag: not a prefix of a longer one (`--devices`), and not inside a word
            let after = bytes.get(end).copied();
            let whole = after.is_none_or(|c| !(c as char).is_ascii_alphanumeric() && c != b'-' && c != b'_');
            let start_ok = at == 0 || !(bytes[at - 1] as char).is_ascii_alphanumeric();
            if whole && start_ok && best.is_none_or(|(b, _)| at < b) {
                best = Some((at, want));
                break;
            }
            from = end;
        }
    }
    best.map(|(at, want)| (want, &line[at + want.len()..]))
}

/// What follows a flag on its line, value and description: a Go help prints the flag's type (`string`, `int`) and puts the
/// examples in the description (`device ids, for example 0,1`), so both halves are read.
fn value_of(rest: &str) -> String {
    rest.trim().to_string()
}

/// Whether one argument of this flag holds several values, and how.
///
/// A comma list is documented as an example of numbers (`0,1`, `0.6,0.4`), a bracket (`[0,1]`), or the words "list", "ids",
/// "indices" or "devices". Everything else (`--device N`, "the graphics card to use") is one value per flag.
fn list_form(value: &str) -> ListForm {
    let v = value.to_ascii_lowercase();
    let mut digits = v.as_bytes().windows(3);
    let comma_pair = digits.any(|w| w[0].is_ascii_digit() && w[1] == b',' && w[2].is_ascii_digit());
    let several =
        comma_pair || v.contains('[') || v.contains("list") || v.contains("ids") || v.contains("indices") || v.contains("devices");
    if several {
        ListForm::Comma
    } else {
        ListForm::Repeated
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

/// What a launch's device arguments are, and the sentence a plan shows about them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceArgs {
    pub args: Vec<String>,
    /// Why these arguments, or `None` when there was nothing to decide (one card, the usual case).
    pub note: Option<String>,
}

impl DeviceArgs {
    fn none() -> DeviceArgs {
        DeviceArgs::default()
    }
}

/// The device arguments of the **GGUF route** (`strata.exe`): `--gpu <n>` for one card, and the engine's own split flags for
/// several — `--layer-split auto` plus `--split-device`, or `--tensor-split` (weights proportional to each card's video memory)
/// when the help documents only that.
///
/// `cards` are the engines' own device numbers (0-based, in the probe's order) and `weights` the same cards' total video memory in
/// MiB. `help` is what [`read_help`] found: `None` when the engine could not be asked.
pub fn gguf_device_args(help: Help<'_>, cards: &[usize], weights: &[u64]) -> DeviceArgs {
    let ids: Vec<String> = cards.iter().map(usize::to_string).collect();
    match ids.len() {
        0 => DeviceArgs::none(),
        1 => DeviceArgs { args: vec!["--gpu".into(), ids[0].clone()], note: None },
        _ => {
            let h = match help {
                Help::Asked(Some(h)) => h,
                Help::Asked(None) => {
                    return DeviceArgs {
                        args: vec!["--gpu".into(), ids[0].clone()],
                        note: Some(format!(
                            "Plinth could not ask this build which multi-GPU flags it takes (its `--help` did not answer), so it is started on card {} alone; cards {} stay idle. Add the flags this build documents to the extra arguments (for example `--layer-split auto --split-device {}`) to use them.",
                            ids[0],
                            ids[1..].join(", "),
                            ids.join(",")
                        )),
                    };
                }
                Help::NotRun => {
                    return DeviceArgs {
                        args: vec!["--gpu".into(), ids[0].clone()],
                        note: Some(format!(
                            "A real start reads this build's own `--help` and, when it documents `--layer-split` with `--split-device`, spreads the model over cards {}; this preview runs nothing, so the line shows the single-card form. Nothing is refused, and cards {} are not left out by choice.",
                            ids.join(" and "),
                            ids[1..].join(", ")
                        )),
                    };
                }
            };
            if h.spreads_by_device() {
                let mut args = vec!["--layer-split".to_string(), "auto".to_string()];
                args.extend(list_args("--split-device", &ids, h.split_device.unwrap_or(ListForm::Comma)));
                return DeviceArgs {
                    args,
                    note: Some(format!(
                        "The model is spread over {} cards ({}), because this build documents `--layer-split auto --split-device`.",
                        ids.len(),
                        cards_note(cards, weights)
                    )),
                };
            }
            if h.spreads_by_tensor() {
                let w: Vec<String> = if weights.len() == cards.len() && weights.iter().all(|v| *v > 0) {
                    weights.iter().map(u64::to_string).collect()
                } else {
                    cards.iter().map(|_| "1".to_string()).collect()
                };
                let mut args = vec!["--layer-split".to_string(), "auto".to_string()];
                args.extend(list_args("--tensor-split", &w, h.tensor_split.unwrap_or(ListForm::Comma)));
                return DeviceArgs {
                    args,
                    note: Some(format!(
                        "The model is spread over {} cards ({}), in proportion to their video memory, because this build documents `--layer-split auto --tensor-split`.",
                        ids.len(),
                        cards_note(cards, weights)
                    )),
                };
            }
            DeviceArgs {
                args: vec!["--gpu".into(), ids[0].clone()],
                note: Some(format!(
                    "This build's `--help` does not document `--layer-split` with `--split-device`, so this launch is started on card {} alone and cards {} stay idle (nothing is refused). Add `--layer-split auto --split-device {}` to the extra arguments if this build has it, or choose one card in Parameters.",
                    ids[0],
                    ids[1..].join(", "),
                    ids.join(",")
                )),
            }
        }
    }
}

/// The device argument of a route whose engine takes **one** `--device <n>` (the native `.strata` route's `strata-q4-lite.exe`,
/// PolyStrata's `strata-poly.exe`): `--device <n>`.
///
/// Several cards are passed as the whole set (`--device 0,1`) only when the engine's own help documents that its `--device` takes
/// more than one number. Otherwise the launch starts on the first card of the set and the note says so plainly: this route takes one
/// card today, the person can still start it, and Parameters can name another card. `route` is the name the note uses.
pub fn single_device_args(help: Help<'_>, cards: &[usize], route: &str) -> DeviceArgs {
    let ids: Vec<String> = cards.iter().map(usize::to_string).collect();
    match ids.len() {
        0 => DeviceArgs::none(),
        1 => DeviceArgs { args: vec!["--device".into(), ids[0].clone()], note: None },
        _ => match help {
            Help::Asked(Some(h)) if h.device == Some(ListForm::Comma) => DeviceArgs {
                args: list_args("--device", &ids, ListForm::Comma),
                note: Some(format!(
                    "This build's `--help` says `--device` takes several numbers, so the {route} is given all {} cards ({}).",
                    ids.len(),
                    ids.join(",")
                )),
            },
            // the help documents `--device` with one number per flag: one card
            Help::Asked(Some(_)) => DeviceArgs {
                args: vec!["--device".into(), ids[0].clone()],
                note: Some(format!(
                    "The {route} takes one graphics card (its `--device` names one number), so this launch uses card {} and cards {} stay idle; nothing is refused. Choose a card in Parameters (or `--devices`) to use another one, and use the GGUF route (strata.exe) to spread a model over several cards.",
                    ids[0],
                    ids[1..].join(", ")
                )),
            },
            Help::Asked(None) => DeviceArgs {
                args: vec!["--device".into(), ids[0].clone()],
                note: Some(format!(
                    "Plinth could not ask this build whether its `--device` takes several numbers, so the {route} is given one card ({}) and cards {} stay idle; nothing is refused. Choose a card in Parameters (or `--devices`) to use another one.",
                    ids[0],
                    ids[1..].join(", ")
                )),
            },
            Help::NotRun => DeviceArgs {
                args: vec!["--device".into(), ids[0].clone()],
                note: Some(format!(
                    "A real start reads this build's own `--help` and gives the {route} several cards when it says `--device` takes several numbers; this preview runs nothing, so the line names card {}. Cards {} are not left out by choice.",
                    ids[0],
                    ids[1..].join(", ")
                )),
            },
        },
    }
}

/// The device argument of a route whose engine documents `--device` only sometimes (PolyStrata's `strata-poly.exe`): the whole set
/// when the help says `--device` takes several numbers, one card when it takes one, and **no flag at all** when the help does not
/// document `--device`.
///
/// Naming no card is not the same as naming the wrong one: an engine without the flag picks the cards itself, which is the widening
/// choice (`auto`), and the plan's figures are still the total of every card. A flag the build might not know would end the start.
pub fn optional_device_args(help: Help<'_>, cards: &[usize], route: &str) -> DeviceArgs {
    let no_flag = match help {
        Help::Asked(Some(h)) if h.device.is_some() => return single_device_args(help, cards, route),
        // the build was asked and its help has no such flag
        Help::Asked(Some(_)) => "This build's `--help` documents no `--device`, so",
        Help::Asked(None) => "Plinth could not ask this build for its `--help`, so",
        Help::NotRun => "A real start reads this build's own `--help` and names the cards only where that help documents `--device`; this preview runs nothing, so",
    };
    let ids: Vec<String> = cards.iter().map(usize::to_string).collect();
    DeviceArgs {
        args: Vec::new(),
        note: (!ids.is_empty()).then(|| {
            format!(
                "{no_flag} the {route} is given no card argument and picks the cards itself; the figures above are the total of every card it may use ({}).",
                ids.join(", ")
            )
        }),
    }
}

/// `--flag a,b` or `--flag a --flag b`, as the help documents it.
fn list_args(flag: &str, values: &[String], form: ListForm) -> Vec<String> {
    match form {
        ListForm::Comma => vec![flag.to_string(), values.join(",")],
        ListForm::Repeated => values.iter().flat_map(|v| [flag.to_string(), v.clone()]).collect(),
    }
}

/// "card 0 (16303 MiB) + card 1 (24576 MiB)", for a plan's note.
fn cards_note(cards: &[usize], weights: &[u64]) -> String {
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

type Key = (PathBuf, u64, Option<SystemTime>);

/// What a start already read from this build's `--help`, when one has: never runs the engine. A preview, and a plan's note, use this
/// so that they decide from what is known without starting a program.
pub fn known_help(exe: &Path) -> Option<HelpFlags> {
    let meta = std::fs::metadata(exe).ok()?;
    let key: Key = (exe.to_path_buf(), meta.len(), meta.modified().ok());
    cache().lock().unwrap().get(&key).copied()
}

fn cache() -> &'static Mutex<HashMap<Key, HelpFlags>> {
    static C: std::sync::OnceLock<Mutex<HashMap<Key, HelpFlags>>> = std::sync::OnceLock::new();
    C.get_or_init(Default::default)
}

/// Runs `<exe> --help` (a fraction of a second; no model is loaded and nothing is written) and reads the flags it documents.
///
/// `None` when the engine could not be asked (it did not start, printed nothing, or did not answer in 30 seconds) — an unknown, never
/// a "no". A good answer is remembered per file (path, size, modification time), so a start asks once per build.
pub fn read_help(exe: &Path) -> Option<HelpFlags> {
    let meta = std::fs::metadata(exe).ok()?;
    let key: Key = (exe.to_path_buf(), meta.len(), meta.modified().ok());
    if let Some(v) = cache().lock().unwrap().get(&key) {
        return Some(*v);
    }
    plinth_runtime::dialogs::no_system_error_dialogs();
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--help").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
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
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if t0.elapsed() < Duration::from_secs(30) => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Err(_) => return None,
        }
    }
    let text = reader.join().unwrap_or_default();
    if text.trim().is_empty() {
        return None;
    }
    let flags = parse_help(&text);
    cache().lock().unwrap().insert(key, flags);
    Some(flags)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape of a Go engine's help: the flag, its value, two or more spaces, the description.
    const GO_HELP: &str = "\
Usage of strata:
  -m, --model string            the model file to read
      --gpu int                 CUDA device index to run on (default 0)
      --layer-split string      how the layers are split over the devices: none, layer, row or auto (default \"layer\")
      --split-device string     device ids to spread the layers over, for example 0,1 or 1,0,2
      --tensor-split string     fraction of the model per device, for example 0.6,0.4
      --kv string               cache type (fp16, int8)
";

    /// The shape of a C++ engine's help: the same values, spaced by tabs and two spaces.
    const NATIVE_HELP: &str = "\
usage: strata-q4-lite [options]
  --model PATH            the .strata pack
  --device N              the graphics card to use (default: 0)
  --kv TYPE               fp16|int8|q4_0
  --vram-reserve MIB      video memory kept free
";

    #[test]
    fn a_go_route_help_is_read_with_the_form_of_each_value() {
        let h = parse_help(GO_HELP);
        assert!(h.gpu && h.layer_split, "{h:?}");
        assert_eq!(h.split_device, Some(ListForm::Comma), "the help shows 0,1: one comma list");
        assert_eq!(h.tensor_split, Some(ListForm::Comma), "{h:?}");
        assert_eq!(h.device, None, "this build has no --device");
        assert!(h.spreads_by_device() && h.spreads_by_tensor());
    }

    #[test]
    fn a_native_help_whose_device_takes_one_number_is_read_as_one_per_flag() {
        let h = parse_help(NATIVE_HELP);
        assert_eq!(h.device, Some(ListForm::Repeated), "{h:?}");
        assert!(!h.layer_split && h.split_device.is_none() && h.tensor_split.is_none());
        assert!(!h.spreads_by_device(), "the native route documents no split flags");
    }

    #[test]
    fn a_flag_that_is_only_a_prefix_of_another_is_not_confused_with_it() {
        let h = parse_help("  --devices 0,1  the cards\n  --gpu-count 2   how many\n");
        assert_eq!(h.device, None, "`--devices` is not `--device`: {h:?}");
        assert!(!h.gpu, "`--gpu-count` is not `--gpu`: {h:?}");
    }

    #[test]
    fn a_help_that_names_no_graphics_flag_decides_nothing() {
        let h = parse_help("usage: engine\n  --model PATH  the model\n");
        assert_eq!(h, HelpFlags::default());
        assert_eq!(parse_help(""), HelpFlags::default());
    }

    /// A help that documents the model and the context and no graphics flag at all.
    const NO_DEVICE_HELP: &str = "usage: strata-poly
  --model PATH  the shard
  --max-context N  tokens
";

    #[test]
    fn a_route_that_documents_no_device_flag_is_given_none_and_the_engine_picks() {
        // PolyStrata's help may carry no --device at all: no flag, never a card the build does not take
        let h = parse_help(NO_DEVICE_HELP);
        let a = optional_device_args(Help::Asked(Some(&h)), &[0, 1], "PolyStrata");
        assert!(a.args.is_empty(), "{a:?}");
        assert!(a.note.unwrap_or_default().contains("picks the cards itself"));
        // a build that could not be asked is the same, with its own sentence
        let b = optional_device_args(Help::Asked(None), &[0, 1], "PolyStrata");
        assert!(b.args.is_empty());
        assert!(b.note.unwrap_or_default().contains("could not ask"));
        // and once the help names it, the usual forms apply
        let with = HelpFlags { device: Some(ListForm::Comma), ..Default::default() };
        assert_eq!(optional_device_args(Help::Asked(Some(&with)), &[0, 1], "PolyStrata").args, ["--device", "0,1"]);
        let one = HelpFlags { device: Some(ListForm::Repeated), ..Default::default() };
        assert_eq!(optional_device_args(Help::Asked(Some(&one)), &[1], "PolyStrata").args, ["--device", "1"]);
    }

    #[test]
    fn several_cards_of_the_go_route_get_the_split_flags_that_help_documents() {
        let h = parse_help(GO_HELP);
        let a = gguf_device_args(Help::Asked(Some(&h)), &[0, 1], &[16303, 24576]);
        assert_eq!(a.args, ["--layer-split", "auto", "--split-device", "0,1"]);
        assert!(a.note.unwrap_or_default().contains("2 cards"));
        // one card keeps the flag Plinth has always passed
        let one = gguf_device_args(Help::Asked(Some(&h)), &[1], &[16303]);
        assert_eq!(one.args, ["--gpu", "1"]);
        assert_eq!(one.note, None);
        // no card: no flag at all
        assert!(gguf_device_args(Help::Asked(Some(&h)), &[], &[]).args.is_empty());
    }

    #[test]
    fn a_help_that_shows_one_id_per_flag_is_written_that_way() {
        let h = HelpFlags { layer_split: true, split_device: Some(ListForm::Repeated), ..Default::default() };
        let a = gguf_device_args(Help::Asked(Some(&h)), &[0, 1], &[16303, 16303]);
        assert_eq!(a.args, ["--layer-split", "auto", "--split-device", "0", "--split-device", "1"]);
    }

    #[test]
    fn an_engine_that_documents_only_a_tensor_split_gets_weights_from_its_video_memory() {
        let h = HelpFlags { layer_split: true, tensor_split: Some(ListForm::Comma), ..Default::default() };
        let a = gguf_device_args(Help::Asked(Some(&h)), &[0, 1], &[16303, 24576]);
        assert_eq!(a.args, ["--layer-split", "auto", "--tensor-split", "16303,24576"]);
        // a card whose video memory was not read is weighted equally, never dropped
        let b = gguf_device_args(Help::Asked(Some(&h)), &[0, 1], &[0, 0]);
        assert_eq!(b.args, ["--layer-split", "auto", "--tensor-split", "1,1"]);
    }

    #[test]
    fn an_engine_without_the_split_flags_is_started_on_one_card_and_says_so() {
        let h = parse_help(NATIVE_HELP);
        let a = gguf_device_args(Help::Asked(Some(&h)), &[0, 1], &[16303, 24576]);
        assert_eq!(a.args, ["--gpu", "0"]);
        let note = a.note.unwrap_or_default();
        assert!(note.contains("does not document") && note.contains("stay idle") && note.contains("nothing is refused"), "{note}");
    }

    #[test]
    fn an_engine_that_cannot_be_asked_is_started_on_one_card_and_says_that_too() {
        // a real start that asked and got no answer: one card, and the sentence says why
        let a = gguf_device_args(Help::Asked(None), &[0, 2], &[16303, 24576]);
        assert_eq!(a.args, ["--gpu", "0"]);
        let note = a.note.unwrap_or_default();
        assert!(note.contains("could not ask") && note.contains("cards 2 stay idle"), "{note}");
        // a preview ran nothing: the same single-card line, and a sentence about what a real start decides
        let p = gguf_device_args(Help::NotRun, &[0, 2], &[16303, 24576]);
        assert_eq!(p.args, ["--gpu", "0"]);
        let note = p.note.unwrap_or_default();
        assert!(note.contains("A real start reads this build's own `--help`") && note.contains("cards 0 and 2"), "{note}");
    }

    #[test]
    fn the_native_route_takes_the_whole_set_only_when_its_help_says_it_takes_several() {
        let one = single_device_args(Help::NotRun, &[0], "native route");
        assert_eq!(one.args, ["--device", "0"]);
        assert_eq!(one.note, None);
        // a help that names one card: the first card of the set, said plainly, never a refusal
        let h = parse_help(NATIVE_HELP);
        let a = single_device_args(Help::Asked(Some(&h)), &[1, 2], "native `.strata` route");
        assert_eq!(a.args, ["--device", "1"]);
        let note = a.note.unwrap_or_default();
        assert!(note.contains("takes one graphics card") && note.contains("cards 2 stay idle"), "{note}");
        // a help that says --device takes several: the whole set
        let many = HelpFlags { device: Some(ListForm::Comma), ..Default::default() };
        assert_eq!(single_device_args(Help::Asked(Some(&many)), &[0, 1], "native route").args, ["--device", "0,1"]);
        // a help that documents one per flag but not a list: still one card, no guessing
        let repeated = HelpFlags { device: Some(ListForm::Repeated), ..Default::default() };
        assert_eq!(single_device_args(Help::Asked(Some(&repeated)), &[0, 1], "native route").args, ["--device", "0"]);
    }
}
