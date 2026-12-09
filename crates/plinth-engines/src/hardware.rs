//! The hardware facts the engine adapters need.
//!
//! `plinth-runtime` owns the real `HardwareProfile`. Until it lands, this crate takes only the
//! handful of fields it actually reads, through this small struct. Integration maps
//! `HardwareProfile` onto it (or replaces it) in one place.

use std::path::PathBuf;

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

impl HardwareFacts {
    /// Index in [`gpus`](Self::gpus) of the card a launch and its memory estimate both mean: the NVIDIA card with the
    /// most memory, else the card with the most memory. This is the one device choice. The estimate reads this card's
    /// memory, and an engine that is told a device number (Strata's `--device` and `--gpu`) is given this index, so the
    /// two cannot name different cards.
    pub fn launch_gpu_index(&self) -> Option<usize> {
        let best = |nvidia_only: bool| {
            self.gpus
                .iter()
                .enumerate()
                .filter(|(_, g)| !nvidia_only || g.vendor == GpuVendor::Nvidia)
                .max_by_key(|(i, g)| (g.vram_total_mib, std::cmp::Reverse(*i)))
                .map(|(i, _)| i)
        };
        best(true).or_else(|| best(false))
    }

    /// The card [`launch_gpu_index`](Self::launch_gpu_index) names.
    pub fn primary_gpu(&self) -> Option<&GpuFacts> {
        self.launch_gpu_index().map(|i| &self.gpus[i])
    }

    /// Index of the primary card within a vendor's device list.
    pub(crate) fn launch_vendor_index(&self, vendor: GpuVendor) -> Option<usize> {
        let index = self.launch_gpu_index()?;
        (self.gpus[index].vendor == vendor).then(|| self.gpus[..index].iter().filter(|g| g.vendor == vendor).count())
    }

    /// More than one card is installed. The numbering an engine uses for a device (CUDA orders the cards fastest
    /// first, `nvidia-smi` by bus) is not known to Plinth, so with several cards it cannot tell for sure which one a
    /// launch will use and whose free memory is the one that counts.
    pub fn several_gpus(&self) -> bool {
        self.gpus.len() > 1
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
pub const NVIDIA_SMI_QUERY: &str = "nvidia-smi --query-gpu=name,memory.total,memory.free,driver_version,compute_cap --format=csv,noheader,nounits";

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
                "the graphics card: its name, its video memory and how much of it is free, the driver version and the compute capability. This PC's NVIDIA driver did not answer NVML and Windows lists no display adapter, and a preview starts no program. A real start reads them with `{NVIDIA_SMI_QUERY}`, so the command line shown here is the one for a start that finds no card: a real start that finds one may put part of the model on it"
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
            "--query-gpu=name,memory.total,memory.free,driver_version,compute_cap",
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

    fn card(name: &str, free: Option<u64>) -> GpuFacts {
        GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: 16_303, vram_free_mib: free, compute_capability: Some((12, 0)), driver_version: Some("621.40".into()) }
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

    #[test]
    fn parses_nvidia_smi_csv() {
        let g = parse_nvidia_smi("NVIDIA GeForce RTX 5070 Ti, 16303, 13733, 621.40, 12.0\n");
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].vram_total_mib, 16303);
        assert_eq!(g[0].compute_capability, Some((12, 0)));
        assert_eq!(g[0].driver_major(), Some(621));
    }

    #[test]
    fn bad_lines_are_skipped() {
        assert!(parse_nvidia_smi("garbage\n\n").is_empty());
    }
}
