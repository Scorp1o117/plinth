//! The hardware facts the engine adapters need.
//!
//! `plinth-runtime` owns the real `HardwareProfile`. Until it lands, this crate takes only the
//! handful of fields it actually reads, through this small struct. Integration maps
//! `HardwareProfile` onto it (or replaces it) in one place.

use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuFacts {
    pub name: String,
    pub vendor: GpuVendor,
    pub vram_total_mib: u64,
    pub vram_free_mib: Option<u64>,
    /// NVIDIA CUDA compute capability, for example `(12, 0)` for Blackwell consumer cards.
    pub compute_capability: Option<(u32, u32)>,
    /// NVIDIA driver version string as `nvidia-smi` prints it, for example `"621.40"`.
    pub driver_version: Option<String>,
    /// NVIDIA's immutable GPU UUID (`GPU-...`) when the probe returned it; KVMem's reviewed
    /// CUDA launcher requires it. Never fabricated from a name or index.
    #[serde(default)]
    pub uuid: Option<String>,
}

impl GpuFacts {
    /// Major part of the driver version (`621` for `"621.40"`).
    pub fn driver_major(&self) -> Option<u32> {
        self.driver_version
            .as_deref()?
            .split('.')
            .next()?
            .trim()
            .parse()
            .ok()
    }

    /// Is the driver at least `major.minor`? `None` when the version could not be read or parsed. CUDA packages state
    /// their floor with both parts (Strata's Windows CUDA 12 floor is `576.02`, Windows CUDA 12.9 GA's own number), and
    /// 576.00 and 576.02 are different answers, so the comparison is on the pair and never on the major alone.
    pub fn driver_at_least(&self, major: u32, minor: u32) -> Option<bool> {
        let text = self.driver_version.as_deref()?;
        let mut parts = text.trim().split('.');
        let have_major: u32 = parts.next()?.parse().ok()?;
        let have_minor: u32 = parts.next().and_then(|m| m.trim().parse().ok()).unwrap_or(0);
        Some((have_major, have_minor) >= (major, minor))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HardwareFacts {
    pub gpus: Vec<GpuFacts>,
    pub ram_total_bytes: u64,
    pub ram_free_bytes: Option<u64>,
}

/// Which graphics cards one launch may use.
///
/// `Auto` is Plinth's default and means what the owner's rule of 2026-12-10 asks for: **every card that is suitable for the
/// engine**, so the engine spreads the model over all of them. Plinth used to take the conservative route instead (one card,
/// decided by size), which stopped a PC with two cards from using the second one. `Cards` is a person's explicit choice, with
/// indices into [`HardwareFacts::gpus`] (the order the probe lists them, which is the order the plan, the Parameters screen and
/// `plinth hw` show). `Cpu` keeps the launch off every card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "DevicesRepr", into = "DevicesRepr")]
pub enum Devices {
    Auto,
    Cpu,
    Cards(Vec<usize>),
}

impl Default for Devices {
    fn default() -> Self {
        Devices::Auto
    }
}

impl Devices {
    /// The cards a person named, `None` for `Auto` and `Cpu`.
    pub fn chosen(&self) -> Option<&[usize]> {
        match self {
            Devices::Cards(v) => Some(v),
            _ => None,
        }
    }

    /// Keep every part of this launch off the graphics card.
    pub fn is_cpu(&self) -> bool {
        *self == Devices::Cpu
    }
}

impl std::fmt::Display for Devices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Devices::Auto => f.write_str("auto"),
            Devices::Cpu => f.write_str("cpu"),
            Devices::Cards(v) => f.write_str(&v.iter().map(usize::to_string).collect::<Vec<_>>().join(",")),
        }
    }
}

impl FromStr for Devices {
    type Err = String;

    /// `auto` (or `all`), `cpu` (or `none`), one index (`1`) or a comma list (`0,1`).
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        let text = s.trim();
        match text.to_ascii_lowercase().as_str() {
            "" | "auto" | "all" => Ok(Devices::Auto),
            "cpu" | "none" => Ok(Devices::Cpu),
            _ => {
                let mut cards = Vec::new();
                for part in text.split(',') {
                    let n: usize = part.trim().parse().map_err(|_| format!("unknown device choice {text:?}; use auto, cpu, or card numbers such as 0 or 0,1"))?;
                    if !cards.contains(&n) {
                        cards.push(n);
                    }
                }
                Ok(Devices::Cards(cards))
            }
        }
    }
}

/// [`Devices`] as JSON reads it: a word (`auto`, `cpu`) or an array of card numbers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum DevicesRepr {
    Word(String),
    Cards(Vec<usize>),
}

impl From<Devices> for DevicesRepr {
    fn from(d: Devices) -> Self {
        match d {
            Devices::Auto => DevicesRepr::Word("auto".into()),
            Devices::Cpu => DevicesRepr::Word("cpu".into()),
            Devices::Cards(v) => DevicesRepr::Cards(v),
        }
    }
}

impl TryFrom<DevicesRepr> for Devices {
    type Error = String;

    fn try_from(r: DevicesRepr) -> std::result::Result<Self, Self::Error> {
        match r {
            DevicesRepr::Word(w) => w.parse(),
            DevicesRepr::Cards(v) => {
                if v.is_empty() {
                    return Err("the device list is empty: name at least one card, or use auto".into());
                }
                let mut out: Vec<usize> = Vec::new();
                for n in v {
                    if !out.contains(&n) {
                        out.push(n);
                    }
                }
                Ok(Devices::Cards(out))
            }
        }
    }
}

/// The cards one launch uses: a subset of [`HardwareFacts::gpus`], in the probe's order.
///
/// Every memory figure a launch depends on (free video memory the context is sized from, the estimate, the plan's note) is the
/// **sum over this set**, never one card's. That is what makes two 16 GB cards one 32 GB place for the engine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GpuSet {
    /// Indices into [`HardwareFacts::gpus`].
    pub indices: Vec<usize>,
}

impl GpuSet {
    pub fn len(&self) -> usize {
        self.indices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// More than one card: the engine is expected to spread layers over them.
    pub fn is_multi(&self) -> bool {
        self.indices.len() > 1
    }

    /// Total video memory of the set, in MiB.
    pub fn total_mib(&self, hw: &HardwareFacts) -> u64 {
        self.indices.iter().filter_map(|i| hw.gpus.get(*i)).map(|g| g.vram_total_mib).sum()
    }

    /// Free video memory of the whole set, in MiB. `None` when one card of the set does not report it: a figure that leaves a
    /// card out would size the context against memory nobody checked.
    pub fn free_mib(&self, hw: &HardwareFacts) -> Option<u64> {
        let mut total = 0u64;
        for i in &self.indices {
            total += hw.gpus.get(*i)?.vram_free_mib?;
        }
        (!self.indices.is_empty()).then_some(total)
    }

    /// The cards' names, for a plan's note.
    pub fn names(&self, hw: &HardwareFacts) -> Vec<String> {
        self.indices.iter().filter_map(|i| hw.gpus.get(*i)).map(|g| g.name.clone()).collect()
    }

    /// This set without `i`, for a note about a card a launch leaves idle.
    pub fn without(&self, i: usize) -> GpuSet {
        GpuSet { indices: self.indices.iter().copied().filter(|n| *n != i).collect() }
    }
}

impl HardwareFacts {
    /// The cards that can take an engine of this vendor: every card of that vendor, in probe order (no card of another vendor
    /// is offered to a CUDA build). `None` for a backend that does not name a vendor (a CPU or unified build) keeps every card.
    pub fn suitable_gpus(&self, vendor: Option<GpuVendor>) -> Vec<usize> {
        self.gpus.iter().enumerate().filter(|(_, g)| vendor.is_none_or(|v| g.vendor == v)).map(|(i, _)| i).collect()
    }

    /// The cards a launch with `devices` uses for a build of `vendor`. `Auto` is every suitable card (the default: the engine
    /// spreads the model over the whole PC); `Cards` is the person's own list, kept as given (out-of-range numbers dropped); `Cpu`
    /// uses none.
    pub fn select_gpus(&self, devices: &Devices, vendor: Option<GpuVendor>) -> GpuSet {
        match devices {
            Devices::Auto => GpuSet { indices: self.suitable_gpus(vendor) },
            Devices::Cpu => GpuSet::default(),
            Devices::Cards(want) => {
                let mut indices: Vec<usize> = Vec::new();
                for n in want {
                    if *n < self.gpus.len() && !indices.contains(n) {
                        indices.push(*n);
                    }
                }
                indices.sort_unstable();
                GpuSet { indices }
            }
        }
    }

    /// The cards one launch uses, from the person's [`Devices`] choice and the build's vendor: every card that suits the vendor by
    /// default, the chosen list when one is given, none when the launch stays on the processor.
    ///
    /// `gpu_only_engine` is an engine that cannot run on the processor (every Strata-family engine): a `Cpu` choice cannot be honoured
    /// there, so it is answered with `Auto` and the second element is `true`, for the plan's note. That is not a refusal — the person
    /// still starts the model, on the cards the engine has.
    pub fn launch_gpus(&self, devices: &Devices, vendor: Option<GpuVendor>, force_cpu: bool, gpu_only_engine: bool) -> (GpuSet, bool) {
        let ignored = gpu_only_engine && devices.is_cpu();
        if force_cpu {
            return (GpuSet::default(), ignored);
        }
        let choice = if ignored { Devices::Auto } else { devices.clone() };
        (self.select_gpus(&choice, vendor), ignored)
    }

    /// Index in [`gpus`](Self::gpus) of the card a launch is anchored on: the **best** NVIDIA card, else the least bad card of
    /// another vendor. A launch that may use several cards keeps them all in [`GpuSet`], and a plan's notes name that set; this is
    /// the one card an engine that only takes one is given (see [`Self::best_card`]), and what a single-card figure (a clock, a
    /// driver floor) reads. It is not the largest card by itself: a big card another program has filled, or one this build has no
    /// kernels for, is not the card a start would rather use.
    pub fn launch_gpu_index(&self) -> Option<usize> {
        let all: GpuSet = GpuSet { indices: (0..self.gpus.len()).collect() };
        self.best_card(&all, Some(GpuVendor::Nvidia), None).or_else(|| self.best_card(&all, None, None))
    }

    /// The card of `set` a one-card launch should use, or `None` when `set` is empty. `prefer` limits the first look to one
    /// vendor (the NVIDIA card of the anchor); `vendor` is the backend's vendor when the caller wants a card that build can run on.
    ///
    /// The ranking, best first (nothing here is guessed from one figure):
    ///
    /// 1. **Backend compatibility** — a card of the backend's vendor whose class has kernels in a build Plinth installs runs
    ///    before one that cannot (`NvidiaGen::cuda`, an AMD family with a HIP package). A card whose class cannot be read is not
    ///    demoted: it is a may-run, placed after the ones known to run.
    /// 2. **Architecture / compute** — the newer NVIDIA generation first (Blackwell, Ada, Ampere, Turing, Pascal/Volta), then the
    ///    card class's own ranking for AMD and Intel; a card nobody can classify comes last.
    /// 3. **Free video memory**, then **total video memory** — with the knowledge that the free figure is only a reading: a card
    ///    that does not report it is not assumed to be full, it is ranked by its total.
    /// 4. **Probe order** — the last tiebreak is the order the probe listed the cards, never the only one.
    pub fn best_card(&self, set: &GpuSet, prefer: Option<GpuVendor>, vendor: Option<GpuVendor>) -> Option<usize> {
        let rank = |i: usize, g: &GpuFacts| -> (u8, u8, u64, u64, std::cmp::Reverse<usize>) {
            let of_vendor = vendor.is_none_or(|v| g.vendor == v);
            // 1. can this card run the chosen backend at all? yes / unknown / no
            let compat = if !of_vendor {
                0
            } else if crate::hwclass::card_can_run(g) {
                2
            } else {
                crate::hwclass::card_support(g)
            };
            // 2. architecture and compute class
            let class = crate::hwclass::class_rank(g);
            // 3./4. free, then total video memory; probe order last
            (compat, class, g.vram_free_mib.unwrap_or(0), g.vram_total_mib, std::cmp::Reverse(i))
        };
        let pick = |only: Option<GpuVendor>| {
            set.indices
                .iter()
                .filter(|i| only.is_none_or(|v| self.gpus.get(**i).is_some_and(|g| g.vendor == v)))
                .filter_map(|i| self.gpus.get(*i).map(|g| (*i, rank(*i, g))))
                .max_by(|(ia, ra), (ib, rb)| ra.cmp(rb).then(ib.cmp(ia)))
                .map(|(i, _)| i)
        };
        prefer.and_then(|v| pick(Some(v))).or_else(|| pick(None))
    }

    /// The card [`launch_gpu_index`](Self::launch_gpu_index) names.
    pub fn primary_gpu(&self) -> Option<&GpuFacts> {
        self.launch_gpu_index().map(|i| &self.gpus[i])
    }

    /// Index of each of `set`'s cards within its own vendor's device list (the number an engine's `--device n` takes).
    pub fn vendor_indices(&self, set: &GpuSet) -> Vec<usize> {
        set.indices
            .iter()
            .filter_map(|i| {
                let g = self.gpus.get(*i)?;
                Some(self.gpus[..*i].iter().filter(|o| o.vendor == g.vendor).count())
            })
            .collect()
    }

    /// Free RAM right now, or `None` when the system will not say (or says zero).
    pub fn probe_free_ram() -> Option<u64> {
        Some(ram::total_and_free().1).filter(|v| *v > 0)
    }

    /// Best effort probe used by the CLI until `plinth-runtime` provides the real profile.
    /// Every field degrades on its own; nothing here can fail.
    pub fn probe_basic() -> Self {
        Self {
            gpus: probe_all_adapters(),
            ram_total_bytes: ram::total_and_free().0,
            ram_free_bytes: Some(ram::total_and_free().1).filter(|v| *v > 0),
        }
    }

    /// The facts a preview (`plinth run --dry-run`) may use: it starts no program, neither `nvidia-smi` nor anything else. The memory
    /// comes from the operating system's own API, and the graphics card from NVML — the NVIDIA driver's library, which `nvidia-smi`
    /// itself uses, loaded into this process by its full path from the driver's own folders and nowhere else (see [`crate::nvml`]; the
    /// metrics read the same way, see [`crate::metrics`]). What NVML cannot answer is left out and named in [`PreviewProbe::unknown`],
    /// together with the probe a real start would run; the facts it does hold are the real ones, so a preview on a PC whose driver
    /// answers NVML shows the command line a real start would use.
    pub fn probe_without_processes() -> PreviewProbe {
        let listed = crate::hwclass::probe_display_adapters();
        match nvml_gpus() {
            // NVML is the authority for NVIDIA cards (it also answers the compute capability); the adapters Windows
            // lists fill in the AMD and Intel ones, which NVML never reports.
            Some((gpus, path)) => preview_probe(Some(merge_listed(gpus, listed)), Some(path)),
            None => preview_probe(Some(listed).filter(|v: &Vec<GpuFacts>| !v.is_empty()), None),
        }
    }
}

/// The command a real start runs to read the graphics card; the preview names it for the facts it could not read.
pub const NVIDIA_SMI_QUERY: &str = "nvidia-smi --query-gpu=name,memory.total,memory.free,driver_version,compute_cap,uuid --format=csv,noheader,nounits";

/// What [`HardwareFacts::probe_without_processes`] found, and what it could not find because reading it needs a program.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewProbe {
    /// The facts known without starting a program.
    pub facts: HardwareFacts,
    /// Whether any adapter was read: true when NVML answered for an NVIDIA card, or when Windows lists a card. `false`
    /// means the card facts are unknown rather than absent.
    pub gpu_read: bool,
    /// The facts a preview left out, in words, and what a real start reads them with: empty when nothing is missing.
    pub unknown: Vec<String>,
    /// The full path of the library the cards were read from ([`crate::nvml`]): `None` exactly when [`Self::gpu_read`] is `false`.
    pub nvml_path: Option<PathBuf>,
}

/// The cards NVIDIA's own library lists and the path it was loaded from, or `None` when it cannot be loaded (no NVIDIA driver on this PC,
/// or not Windows): no program is started either way. `Some((vec![], _))` means the driver answered and there is no NVIDIA card.
#[cfg(windows)]
fn nvml_gpus() -> Option<(Vec<GpuFacts>, PathBuf)> {
    const MIB: u64 = 1024 * 1024;
    // by full path from the driver's own folders: never the bare name, which the loader resolves through this application's folder before
    // the system folders
    let (nvml, path) = crate::nvml::open()?;
    let n = nvml.device_count().ok()?;
    let driver = nvml.sys_driver_version().ok();
    let mut out = Vec::new();
    for i in 0..n {
        let Ok(d) = nvml.device_by_index(i) else { continue };
        let (Ok(name), Ok(mem)) = (d.name(), d.memory_info()) else { continue };
        let compute_capability = d
            .cuda_compute_capability()
            .ok()
            .and_then(|c| Some((u32::try_from(c.major).ok()?, u32::try_from(c.minor).ok()?)));
        out.push(GpuFacts {
            name,
            vendor: GpuVendor::Nvidia,
            vram_total_mib: mem.total / MIB,
            vram_free_mib: Some(mem.free / MIB),
            compute_capability,
            driver_version: driver.clone(),
            uuid: d.uuid().ok(),
        });
    }
    Some((out, path))
}

#[cfg(not(windows))]
fn nvml_gpus() -> Option<(Vec<GpuFacts>, PathBuf)> {
    None
}

/// [`HardwareFacts::probe_without_processes`] with the answer of NVIDIA's library given, so that both outcomes are tested on any PC and
/// without a card; nothing here starts a program.
fn preview_probe(gpus: Option<Vec<GpuFacts>>, nvml_path: Option<PathBuf>) -> PreviewProbe {
    let (total, free) = ram::total_and_free();
    let gpu_read = gpus.is_some();
    let (gpus, unknown) = match gpus {
        Some(cards) => (cards, Vec::new()),
        None => (
            Vec::new(),
            vec![format!(
                "the graphics card: its name, its video memory and how much of it is free, the driver version and the compute capability. This PC's NVIDIA driver did not answer and the system lists no display adapter, and a preview starts no program. A real start reads them with `{NVIDIA_SMI_QUERY}`, so the command line shown here is the one for a start that finds no card: a real start that finds one may put part of the model on it"
            )],
        ),
    };
    PreviewProbe {
        facts: HardwareFacts { gpus, ram_total_bytes: total, ram_free_bytes: Some(free).filter(|v| *v > 0) },
        gpu_read,
        unknown,
        nvml_path,
    }
}

/// Every adapter this PC has: `nvidia-smi`'s answer for NVIDIA cards (the compute capability and driver version are the
/// driver's own), then the adapters Windows lists for AMD and Intel, which `nvidia-smi` never reports.
///
/// `nvidia-smi` stays the authority for NVIDIA: when it answered, an NVIDIA adapter the registry also lists is not added
/// a second time (its figure would carry no compute capability).
fn probe_all_adapters() -> Vec<GpuFacts> {
    merge_listed(probe_nvidia_smi(), crate::hwclass::probe_display_adapters())
}

/// `primary` first (already read), then every `listed` adapter that is not one of them: no NVIDIA card when
/// `primary` answered, and no adapter of the same vendor and name.
fn merge_listed(primary: Vec<GpuFacts>, listed: Vec<GpuFacts>) -> Vec<GpuFacts> {
    let nvidia_read = primary.iter().any(|g| g.vendor == GpuVendor::Nvidia);
    let mut out = primary;
    for g in listed {
        if g.vendor == GpuVendor::Nvidia && nvidia_read {
            continue;
        }
        out.push(g);
    }
    out
}

fn probe_nvidia_smi() -> Vec<GpuFacts> {
    plinth_runtime::dialogs::no_system_error_dialogs();
    let out = std::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,memory.total,memory.free,driver_version,compute_cap,uuid",
            "--format=csv,noheader,nounits",
        ])
        .stdin(std::process::Stdio::null())
        .output();
    let Ok(out) = out else { return Vec::new() };
    if !out.status.success() {
        return Vec::new();
    }
    parse_nvidia_smi(&String::from_utf8_lossy(&out.stdout))
}

/// Parses the CSV printed by `nvidia-smi --query-gpu=name,memory.total,memory.free,driver_version,compute_cap`.
pub fn parse_nvidia_smi(text: &str) -> Vec<GpuFacts> {
    text.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(',').map(str::trim).collect();
            if f.len() < 5 {
                return None;
            }
            let cc = f[4].split_once('.').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
            Some(GpuFacts {
                name: f[0].to_string(),
                vendor: GpuVendor::Nvidia,
                vram_total_mib: f[1].parse().ok()?,
                vram_free_mib: f[2].parse().ok(),
                compute_capability: cc,
                driver_version: Some(f[3].to_string()).filter(|s| !s.is_empty()),
                uuid: f.get(5).map(|s| s.trim()).filter(|s| !s.is_empty() && s.starts_with("GPU-")).map(str::to_string),
            })
        })
        .collect()
}

/// Physical RAM of this PC in bytes (0 if unknown).
pub(crate) fn total_ram_bytes() -> u64 {
    ram::total_and_free().0
}

/// The RAM available to programs right now, in bytes, when the system will say. The conversion reads it for its free-RAM stop.
pub(crate) fn free_ram_bytes() -> Option<u64> {
    match ram::total_and_free() {
        (0, _) | (_, 0) => None,
        (_, free) => Some(free),
    }
}

/// Physical CPU cores (not hardware threads) of this PC; the number of logical processors when the system will not say.
/// What "all cores" means for an engine's thread count: two threads on one core's two hardware threads only fight over it.
/// The probe lives in `plinth-runtime`, where the hardware profile reads the same records.
pub fn physical_cores() -> u32 {
    plinth_runtime::hardware::physical_cores()
}

mod ram {
    #[cfg(windows)]
    pub fn total_and_free() -> (u64, u64) {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: MEMORYSTATUSEX is plain data; dwLength is set as the API requires.
        unsafe {
            let mut s: MEMORYSTATUSEX = std::mem::zeroed();
            s.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut s) != 0 {
                (s.ullTotalPhys, s.ullAvailPhys)
            } else {
                (0, 0)
            }
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn total_and_free() -> (u64, u64) {
        // Linux: `/proc/meminfo` (MemTotal / MemAvailable), the same figures `free` reports.
        let Ok(text) = std::fs::read_to_string("/proc/meminfo") else { return (0, 0) };
        let (mut total_kib, mut avail_kib) = (0u64, 0u64);
        for line in text.lines() {
            let mut parts = line.split_whitespace();
            match (parts.next(), parts.next()) {
                (Some("MemTotal:"), Some(v)) => total_kib = v.parse().unwrap_or(0),
                (Some("MemAvailable:"), Some(v)) => avail_kib = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        (total_kib * 1024, avail_kib * 1024)
    }

    #[cfg(target_os = "macos")]
    pub fn total_and_free() -> (u64, u64) {
        // macOS: `sysctl hw.memsize` is the total; free is answered as the total for P0 (the pages
        // probe is P1), so a caller that needs free RAM treats the machine as empty rather than full.
        let total: u64 = std::process::Command::new("sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
            .unwrap_or(0);
        (total, total)
    }

    #[cfg(not(any(windows, unix)))]
    pub fn total_and_free() -> (u64, u64) {
        (0, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Tuning;

    fn card(name: &str, free: Option<u64>) -> GpuFacts {
        GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: 16_303, vram_free_mib: free, compute_capability: Some((12, 0)), driver_version: Some("621.40".into()), uuid: None }
    }

    /// The library a test's card comes from: a path the driver would use, so that the reported path is a real one.
    fn nvml_path() -> PathBuf {
        PathBuf::from(r"C:\Windows\System32\nvml.dll")
    }

    #[test]
    fn a_preview_that_could_read_the_card_has_nothing_left_to_probe() {
        let p = preview_probe(Some(vec![card("NVIDIA GeForce RTX 5070 Ti", Some(15_000))]), Some(nvml_path()));
        assert!(p.gpu_read && p.unknown.is_empty(), "nothing is missing, so nothing is named: {p:?}");
        assert_eq!(p.facts.gpus[0].name, "NVIDIA GeForce RTX 5070 Ti");
        assert_eq!(p.facts.primary_gpu().and_then(|g| g.vram_free_mib), Some(15_000));
        assert_eq!(p.nvml_path, Some(nvml_path()), "the report says which library answered");
    }

    #[test]
    fn a_driver_that_lists_no_card_leaves_nothing_unknown() {
        // the driver answered: no NVIDIA card is a fact, not a gap, so a real start is not told apart from this preview
        let p = preview_probe(Some(vec![]), Some(nvml_path()));
        assert!(p.gpu_read && p.unknown.is_empty() && p.facts.gpus.is_empty(), "{p:?}");
    }

    #[test]
    fn a_driver_that_did_not_answer_names_the_card_facts_and_the_probe_a_real_start_runs() {
        let p = preview_probe(None, None);
        assert!(!p.gpu_read && p.facts.gpus.is_empty(), "nothing is guessed: {p:?}");
        assert_eq!(p.nvml_path, None, "no library answered, so none is named");
        let text = p.unknown.join(" ");
        assert!(text.contains("graphics card") && text.contains(NVIDIA_SMI_QUERY), "the gap is named with what fills it: {text}");
        assert!(text.contains("starts no program") && text.contains("finds no card"), "{text}");
    }

    /// Two NVIDIA cards and one Intel adapter, the shape of a PC with an integrated display and two cards for the model.
    fn mixed() -> HardwareFacts {
        let mut intel = card("Intel UHD", Some(2_000));
        intel.vendor = GpuVendor::Intel;
        intel.vram_total_mib = 4_000;
        let mut small = card("RTX 3060", Some(10_000));
        small.vram_total_mib = 12_000;
        HardwareFacts { gpus: vec![intel, small, card("RTX 5070 Ti", Some(15_000))], ram_total_bytes: 32 << 30, ram_free_bytes: Some(16 << 30) }
    }

    #[test]
    fn the_default_is_every_card_that_suits_the_build_and_the_total_is_theirs() {
        let hw = mixed();
        // a CUDA build gets the two NVIDIA cards, in the probe's order, and not the Intel adapter
        let (set, ignored) = hw.launch_gpus(&Devices::Auto, Some(GpuVendor::Nvidia), false, true);
        assert_eq!(set.indices, [1, 2]);
        assert!(!ignored);
        assert!(set.is_multi());
        assert_eq!(set.total_mib(&hw), 28_303);
        assert_eq!(set.free_mib(&hw), Some(25_000));
        assert_eq!(set.names(&hw), ["RTX 3060", "RTX 5070 Ti"]);
        // a backend that names no vendor keeps every adapter
        assert_eq!(hw.launch_gpus(&Devices::Auto, None, false, false).0.indices, [0, 1, 2]);
    }

    #[test]
    fn a_chosen_card_wins_over_the_default_and_the_engine_numbers_are_its_own() {
        let hw = mixed();
        let (set, _) = hw.launch_gpus(&Devices::Cards(vec![2]), Some(GpuVendor::Nvidia), false, true);
        assert_eq!(set.indices, [2]);
        assert_eq!(set.total_mib(&hw), 16_303);
        // the engine's own numbering counts that vendor's cards only: the Intel adapter is not a CUDA device
        assert_eq!(hw.vendor_indices(&set), [1]);
        let (both, _) = hw.launch_gpus(&Devices::Cards(vec![0, 2]), Some(GpuVendor::Nvidia), false, true);
        assert_eq!(both.indices, [0, 2], "a chosen list is kept, even a card of another vendor");
        assert_eq!(hw.vendor_indices(&both), [0, 1], "the Intel adapter is number 0 of its own vendor");
        // an index no card has is dropped, not looked up
        assert!(hw.launch_gpus(&Devices::Cards(vec![9]), Some(GpuVendor::Nvidia), false, true).0.is_empty());
    }

    #[test]
    fn a_cpu_choice_and_a_free_memory_gap_are_read_as_they_are() {
        let hw = mixed();
        // the processor, on a launch that can stay there
        assert!(hw.launch_gpus(&Devices::Cpu, Some(GpuVendor::Nvidia), false, false).0.is_empty());
        // an engine that runs on a card only cannot honour it, and says so through the second value
        let (set, ignored) = hw.launch_gpus(&Devices::Cpu, Some(GpuVendor::Nvidia), false, true);
        assert!(ignored && set.is_multi(), "the cards are used, and the plan is told to say why");
        // one card of the set without a free reading leaves the set's figure unknown (never a partial sum)
        let mut blind = hw.clone();
        blind.gpus[1].vram_free_mib = None;
        let set = hw.launch_gpus(&Devices::Auto, Some(GpuVendor::Nvidia), false, true).0;
        assert_eq!(set.free_mib(&blind), None);
        assert_eq!(set.total_mib(&blind), 28_303, "the total is known even when the free figure is not");
    }

    #[test]
    fn the_device_choice_reads_from_a_word_or_a_list_and_back() {
        assert_eq!("auto".parse::<Devices>(), Ok(Devices::Auto));
        assert_eq!("all".parse::<Devices>(), Ok(Devices::Auto));
        assert_eq!("CPU".parse::<Devices>(), Ok(Devices::Cpu));
        assert_eq!("1".parse::<Devices>(), Ok(Devices::Cards(vec![1])));
        assert_eq!("0, 1,1".parse::<Devices>(), Ok(Devices::Cards(vec![0, 1])), "a repeated index is one card");
        assert!("two".parse::<Devices>().is_err());
        assert_eq!(Devices::Cards(vec![0, 2]).to_string(), "0,2");
        // JSON: a word for the two named choices, an array for a list, and the same values back
        let auto: Devices = serde_json::from_str("\"auto\"").unwrap();
        assert_eq!(auto, Devices::Auto);
        let list: Devices = serde_json::from_str("[0,1]").unwrap();
        assert_eq!(list, Devices::Cards(vec![0, 1]));
        assert_eq!(serde_json::to_string(&Devices::Cpu).unwrap(), "\"cpu\"");
        assert_eq!(serde_json::to_string(&list).unwrap(), "[0,1]");
        assert!(serde_json::from_str::<Devices>("[]").is_err(), "the empty list is not a choice");
        assert!(serde_json::from_str::<Devices>("\"gpu\"").is_err(), "an unknown word is refused, not read as auto");
        assert_eq!(Tuning::default().devices, None, "unset is auto, and the field is left out of the JSON");
    }

    /// The one card a one-card route is given: the best of the set, never the first of the probe.
    #[test]
    fn the_best_card_is_chosen_by_compatibility_class_and_free_memory_not_by_probe_order() {
        let card = |name: &str, vendor, mib, free, cc| GpuFacts { name: name.into(), vendor, vram_total_mib: mib, vram_free_mib: free, compute_capability: cc, driver_version: None, uuid: None };
        // the newer architecture wins over the larger card (Blackwell 12 GB over Ada 24 GB)
        let hw = HardwareFacts {
            gpus: vec![card("Ada 24GB", GpuVendor::Nvidia, 24576, Some(22_000), Some((8, 9))), card("Blackwell 12GB", GpuVendor::Nvidia, 12288, Some(11_000), Some((12, 0)))],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        };
        let all = hw.select_gpus(&Devices::Auto, Some(GpuVendor::Nvidia));
        assert_eq!(hw.best_card(&all, Some(GpuVendor::Nvidia), Some(GpuVendor::Nvidia)), Some(1), "the newer architecture");
        // within one class the free reading decides, and a card that does not report it is not assumed full
        let hw = HardwareFacts {
            gpus: vec![card("Ada A", GpuVendor::Nvidia, 16303, Some(2_000), Some((8, 9))), card("Ada B", GpuVendor::Nvidia, 16303, Some(14_000), Some((8, 9))), card("Ada blind", GpuVendor::Nvidia, 24576, None, Some((8, 9)))],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        };
        let all = hw.select_gpus(&Devices::Auto, Some(GpuVendor::Nvidia));
        assert_eq!(hw.best_card(&all, None, None), Some(1), "more free memory of the same class");
        // equal on everything: the probe order is the last tiebreak and nothing else
        let hw = HardwareFacts {
            gpus: vec![card("A", GpuVendor::Nvidia, 16303, Some(10_000), Some((8, 9))), card("B", GpuVendor::Nvidia, 16303, Some(10_000), Some((8, 9)))],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        };
        let all = hw.select_gpus(&Devices::Auto, Some(GpuVendor::Nvidia));
        // the reverse-Probe difference: the later card wins only when the earlier one is worse
        assert_eq!(hw.best_card(&all, None, None), Some(0), "a tie keeps the probe's first card");
        // the anchor (`primary_gpu`) is that same card: a PC whose largest card is a Pascal one does not anchor on it when a newer
        // card is there
        let mixed = HardwareFacts {
            gpus: vec![card("P40", GpuVendor::Nvidia, 24576, Some(20_000), Some((6, 1))), card("RTX 4080", GpuVendor::Nvidia, 16303, Some(15_000), Some((8, 9)))],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        };
        assert_eq!(mixed.launch_gpu_index(), Some(1), "the newer, Ada card is the anchor");
        // an explicit choice is never replaced: the set is the person's, and its best card is the best *of it*
        let chosen = mixed.select_gpus(&Devices::Cards(vec![0]), Some(GpuVendor::Nvidia));
        assert_eq!(chosen.indices, [0]);
        assert_eq!(mixed.best_card(&chosen, Some(GpuVendor::Nvidia), Some(GpuVendor::Nvidia)), Some(0));
    }

    #[test]
    fn parses_nvidia_smi_csv() {
        let g = parse_nvidia_smi("NVIDIA GeForce RTX 5070 Ti, 16303, 13733, 621.40, 12.0\n");
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].vram_total_mib, 16303);
        assert_eq!(g[0].compute_capability, Some((12, 0)));
        assert_eq!(g[0].driver_major(), Some(621));
        assert_eq!(g[0].uuid, None, "an older row without uuid stays unknown");
        let with_uuid = parse_nvidia_smi("NVIDIA GeForce RTX 5070 Ti, 16303, 13733, 621.40, 12.0, GPU-00000000-0000-0000-0000-000000000001\n");
        assert_eq!(with_uuid[0].uuid.as_deref(), Some("GPU-00000000-0000-0000-0000-000000000001"));
        let bad_uuid = parse_nvidia_smi("NVIDIA GeForce RTX 5070 Ti, 16303, 13733, 621.40, 12.0, [N/A]\n");
        assert_eq!(bad_uuid[0].uuid, None);
    }

    #[test]
    fn bad_lines_are_skipped() {
        assert!(parse_nvidia_smi("garbage\n\n").is_empty());
    }
}
