//! Hardware profile of this PC. Every field degrades on its own; the probe never fails as a whole.
//!
//! Sources, in order of trust:
//!
//! * GPUs: `nvidia-smi --query-gpu` (name, VRAM total/free, driver, compute capability, UUID and PCI
//!   bus id). Other adapters (and NVIDIA ones when `nvidia-smi` is missing) come from the display class
//!   registry key (`HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-...}`): name, driver and the
//!   64-bit `HardwareInformation.qwMemorySize`, plus the PnP device id that tells a card on the bus
//!   from a display that only exists in software. Such a virtual display adapter is marked
//!   (`GpuInfo::virtual_display`) rather than dropped, and [`select_primary_gpu`] never lets it stand
//!   in for the card the memory estimate, the engine choice and the hardware card mean (issue #60).
//!   WMI `AdapterRAM` caps at 4 GiB and WMI costs about a second on a cold start, DXGI needs COM; see
//!   the crate README for this deviation.
//! * GPUs on Linux: `nvidia-smi` as above, and `/sys/class/drm/card*` for every card the drivers expose
//!   (PCI vendor/device ids, VRAM size where the driver reports it, the PCI bus id from `uevent`).
//!   The two sources describe the same NVIDIA card, so [`dedupe_gpus`] keeps one entry per PCI bus id
//!   (or UUID) and merges the facts each source has.
//! * CUDA driver version: the header of plain `nvidia-smi` ("CUDA Version: 13.1", or "CUDA UMD
//!   Version: 13.5" on newer drivers).
//! * RAM and per-volume space: native Win32 calls (`GlobalMemoryStatusEx`, `GetDiskFreeSpaceEx`) on Windows;
//!   `/proc/meminfo` (Linux) / `sysctl` (macOS) and `statvfs` on the root volume on Unix.
//! * CPU: registry `CentralProcessor\0` and `GetLogicalProcessorInformationEx` on Windows; `/proc/cpuinfo`
//!   (Linux) / `sysctl machdep.cpu` (macOS) on Unix. OS build: registry on Windows, `/etc/os-release` on Unix.
//! * Volume media type: the storage stack answers first and directly (bus type NVMe, seek-penalty
//!   flag, model), one native call per fixed volume. Only a fixed volume the stack cannot name sends
//!   the probe to `Get-PhysicalDisk`, joined through the disk number of each volume
//!   (`IOCTL_STORAGE_GET_DEVICE_NUMBER`); when every volume is already named, no PowerShell runs at
//!   all (issue #201). Windows only for P0: on Unix the media type stays `Unknown` (P1).
//!
//! On Unix the display-adapter registry list does not exist: NVIDIA cards come from `nvidia-smi` and
//! `/sys/class/drm`, and the two are merged into one entry per card.
//!
//! The slow sources (the two `nvidia-smi` calls, plus PowerShell only when it is needed) run in
//! parallel threads and each is killed after a deadline, so the whole probe stays under about two
//! seconds.

pub mod linux;
pub mod parse;
pub mod summary;
#[cfg(windows)]
mod win;

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub use summary::{GpuClass, HardwareSummary};

/// Kill a slow external source after this long. The probe as a whole targets < 2 s.
pub const SOURCE_DEADLINE: Duration = Duration::from_millis(1700);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaType {
    Nvme,
    Ssd,
    Hdd,
    Unknown,
}

impl MediaType {
    pub fn label(self) -> &'static str {
        match self {
            MediaType::Nvme => "NVMe",
            MediaType::Ssd => "SSD",
            MediaType::Hdd => "HDD",
            MediaType::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuSource {
    NvidiaSmi,
    /// Display class registry key: name, driver and 64-bit VRAM size, no live data.
    Registry,
    /// Linux sysfs (`/sys/class/drm/card*`): PCI vendor/device ids and VRAM size where the
    /// driver exposes it; free VRAM only when `rocm-smi` answered.
    Sysfs,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CpuInfo {
    pub name: String,
    pub physical_cores: Option<u32>,
    pub logical_cores: u32,
    pub max_mhz: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryInfo {
    pub total_bytes: u64,
    pub free_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuInfo {
    pub name: String,
    pub vendor: GpuVendor,
    /// `true` for integrated adapters we can recognise by name (Intel UHD/Iris, AMD Radeon Graphics).
    pub integrated: bool,
    /// `true` when this is a display that exists only in software (an indirect display driver, or a remote-desktop
    /// or screen-casting product's virtual monitor), not a graphics card. Such an adapter stays in the list — the
    /// settings page and the diagnostics show it — but it is never the card a memory estimate or an engine choice
    /// means; see [`select_primary_gpu`]. A profile written before this field existed reads as `false`.
    #[serde(default)]
    pub virtual_display: bool,
    pub vram_total_mib: Option<u64>,
    pub vram_free_mib: Option<u64>,
    pub driver_version: Option<String>,
    /// CUDA compute capability, e.g. `12.0`. NVIDIA only, needs `nvidia-smi`.
    pub compute_capability: Option<String>,
    /// The PCI bus id of the adapter, in the normalised form `0000:01:00.0`, when a source reports one.
    /// `nvidia-smi` and sysfs (Linux) both do, which is how [`dedupe_gpus`] knows that two entries are
    /// one card. A profile written before this field existed reads as `None`.
    #[serde(default)]
    pub pci_bus_id: Option<String>,
    /// The card's own UUID, e.g. `GPU-cc020599-45f5-c57b-99e8-eedb57909d24`. `nvidia-smi` reports it; the
    /// registry and sysfs do not. It is the identity used when no source gives a PCI bus id.
    #[serde(default)]
    pub uuid: Option<String>,
    pub source: GpuSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VolumeInfo {
    /// Mount point: `D:\` on Windows, `/` on Unix.
    pub mount: String,
    pub label: Option<String>,
    pub filesystem: Option<String>,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub media_type: MediaType,
    /// Model of the physical disk behind the volume, when known.
    pub disk_model: Option<String>,
    /// `true` for fixed (internal) disks; removable and network drives are `false`.
    pub fixed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OsInfo {
    pub name: String,
    pub version: Option<String>,
    pub build: Option<u32>,
    pub arch: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteLevel {
    Ok,
    /// The field is filled from a weaker source.
    Degraded,
    /// The field is empty.
    Missing,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProbeNote {
    pub field: String,
    pub level: NoteLevel,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub cpu: Option<CpuInfo>,
    pub memory: Option<MemoryInfo>,
    pub gpus: Vec<GpuInfo>,
    /// Highest CUDA version the installed NVIDIA driver supports, e.g. `13.1`.
    pub cuda_driver_version: Option<String>,
    pub volumes: Vec<VolumeInfo>,
    pub os: Option<OsInfo>,
    /// Plain-language (Chinese) summary for beginners.
    pub summary: HardwareSummary,
    /// Where each field came from and what was missing.
    pub notes: Vec<ProbeNote>,
    pub probe_ms: u64,
}

impl HardwareProfile {
    /// Probe this machine. Total time is bounded by [`SOURCE_DEADLINE`] plus native calls.
    pub fn probe() -> HardwareProfile {
        let started = Instant::now();
        let mut notes = Vec::new();

        // Slow external sources start first and run while the native calls below execute. The storage probe is the
        // exception: it is only started when the native storage stack could not name a fixed volume, and by then the
        // `nvidia-smi` calls above are still running, so the two deadlines overlap instead of adding up.
        #[allow(unused_variables)]
        let (native, media_first, storage, raw) = std::thread::scope(|s| {
            let smi = s.spawn(query_nvidia_smi);
            let header = s.spawn(|| run_nvidia_smi(&[]));
            fn join<T>(h: std::thread::ScopedJoinHandle<'_, Result<T, String>>) -> Result<T, String> {
                h.join().unwrap_or_else(|_| Err("probe thread panicked".into()))
            }
            let mut native = native_system(&mut notes);
            // The storage stack first, per fixed volume (issue #201): it answers in milliseconds, and a machine whose
            // disks it knows never pays for a PowerShell process (1.7 s on the reporting Windows 11 box).
            let media_first = media_ioctl_pass(&mut native.volumes);
            let storage = if needs_physical_disks(media_first) { Some(s.spawn(|| run_powershell(parse::STORAGE_SCRIPT))) } else { None };
            let storage = storage.map(join);
            (native, media_first, storage, Raw { smi: join(smi), smi_header: join(header) })
        });
        let NativeSystem { cpu, memory, os, adapters, mut volumes } = native;

        // GPUs: nvidia-smi first, sysfs/registry adapters for the rest. An adapter another source already described is
        // merged into that entry, so a card two sources can see (nvidia-smi + sysfs on Linux) is listed once.
        let mut gpus: Vec<GpuInfo> = Vec::new();
        match &raw.smi {
            Ok((csv, with_cc)) => match parse::parse_nvidia_smi_csv(csv, *with_cc) {
                Ok(list) if !list.is_empty() => {
                    notes.push(note("gpus.nvidia", NoteLevel::Ok, "nvidia-smi --query-gpu"));
                    gpus.extend(list);
                }
                Ok(_) => notes.push(note("gpus.nvidia", NoteLevel::Missing, "nvidia-smi listed no GPU")),
                Err(e) => notes.push(note("gpus.nvidia", NoteLevel::Degraded, &format!("nvidia-smi output not understood: {e}"))),
            },
            Err(e) => notes.push(note("gpus.nvidia", NoteLevel::Degraded, &format!("nvidia-smi unavailable: {e}"))),
        }
        let have_smi = !gpus.is_empty();
        let mut added = 0;
        let mut merged = 0;
        for g in adapters {
            let key = identity_key(&g);
            if let Some(key) = key {
                if let Some(at) = gpus.iter().position(|seen| identity_key(seen).as_deref() == Some(key.as_str())) {
                    merge_adapter(&mut gpus[at], &g);
                    merged += 1;
                    continue;
                }
            } else if have_smi && g.vendor == GpuVendor::Nvidia {
                // The same card without an identity to prove it: nvidia-smi already describes it better (free VRAM,
                // compute capability), which is the rule this probe had before identities were read.
                merged += 1;
                continue;
            }
            gpus.push(g);
            added += 1;
        }
        let gpus = dedupe_gpus(gpus);
        notes.push(adapters_note(added, merged));

        let cuda_driver_version = match &raw.smi_header {
            Ok(text) => match parse::parse_cuda_version(text) {
                Some(v) => {
                    notes.push(note("cuda_driver_version", NoteLevel::Ok, "nvidia-smi header"));
                    Some(v)
                }
                None => {
                    notes.push(note("cuda_driver_version", NoteLevel::Missing, "no CUDA version in nvidia-smi output"));
                    None
                }
            },
            Err(e) => {
                notes.push(note("cuda_driver_version", NoteLevel::Missing, &format!("nvidia-smi unavailable: {e}")));
                None
            }
        };

        // Volume media type: the storage stack answered above; `Get-PhysicalDisk` is asked about what it left unknown.
        #[cfg(windows)]
        {
            let (media_second, why) = match storage {
                None => (MediaPass::default(), None),
                Some(Ok(json)) => match parse::parse_storage(&json) {
                    Ok(disks) => (media_from_physical_disks(&mut volumes, &disks, native_disk_number), None),
                    Err(e) => (MediaPass::default(), Some(format!("Get-PhysicalDisk output not understood: {e}"))),
                },
                Some(Err(e)) => (MediaPass::default(), Some(format!("Get-PhysicalDisk unavailable: {e}"))),
            };
            if !volumes.is_empty() {
                notes.push(media_note(media_first, media_second, why.as_deref()));
            }
        }
        // Unix has no Get-PhysicalDisk or storage IOCTL: the media type stays honestly unknown rather than guessed.
        #[cfg(not(windows))]
        if !volumes.is_empty() {
            notes.push(note("volumes.media_type", NoteLevel::Missing, "the media type is not read on this platform yet, so it stays unknown"));
        }

        let mut profile = HardwareProfile {
            cpu,
            memory,
            gpus,
            cuda_driver_version,
            volumes,
            os,
            summary: HardwareSummary::default(),
            notes,
            probe_ms: 0,
        };
        profile.summary = HardwareSummary::describe(&profile);
        profile.probe_ms = started.elapsed().as_millis() as u64;
        profile
    }
    /// The card Plinth measures this PC by: the discrete, real adapter with the most video memory, if any. Integrated
    /// adapters are ignored, and so is any adapter [`select_primary_gpu`] reports as a virtual display: a screen that
    /// exists only in software has no memory a model could run in.
    pub fn best_gpu(&self) -> Option<&GpuInfo> {
        select_primary_gpu(&self.gpus).filter(|g| !g.virtual_display && !g.integrated)
    }
}

/// The one card a hardware profile means: the card a memory estimate, an engine recommendation and the hardware card
/// all name. The rules, in order:
///
/// 1. a real adapter before a virtual display adapter ([`GpuInfo::virtual_display`]),
/// 2. a discrete card before an integrated one,
/// 3. more video memory before less, and a card that reports its memory before one that does not,
/// 4. then the name (case-insensitive, ascending), so a tie between two cards resolves the same way however the
///    enumeration ordered them. Without this last step an absent `qwMemorySize` (`None`, once compared as `0`) would
///    let the enumeration order decide, which is the bug in issue #60.
///
/// The selected adapter may be a virtual display when it is the only one there is; callers that need a real card ask
/// [`HardwareProfile::best_gpu`] instead.
pub fn select_primary_gpu(gpus: &[GpuInfo]) -> Option<&GpuInfo> {
    gpus.iter().max_by_key(|g| (!g.virtual_display, !g.integrated, g.vram_total_mib, std::cmp::Reverse(g.name.to_lowercase())))
}

/// A PCI bus id in the one form every source agrees on: `0000:01:00.0`.
///
/// `nvidia-smi` prints an 8-digit PCI domain (`00000000:01:00.0`) and sysfs names the device folder
/// `0000:01:00.0`; both mean the same slot, so the domain is normalised to four digits and the whole id to
/// lower case. Text that is not a bus id gives `None`, so an unreadable value never makes two different
/// cards look like one.
pub fn normalize_pci_bus_id(text: &str) -> Option<String> {
    let t = text.trim().to_ascii_lowercase();
    let (domain, rest) = t.split_once(':')?;
    let (bus, rest) = rest.split_once(':')?;
    let (device, function) = rest.split_once('.')?;
    let domain = u32::from_str_radix(domain, 16).ok()?;
    let bus = u8::from_str_radix(bus, 16).ok()?;
    let device = u8::from_str_radix(device, 16).ok()?;
    let function = u8::from_str_radix(function, 16).ok()?;
    if domain > 0xffff || device > 0x1f || function > 7 {
        return None;
    }
    Some(format!("{domain:04x}:{bus:02x}:{device:02x}.{function:x}"))
}

/// The identity of an adapter across sources: its PCI bus id, else its UUID, lower-cased.
///
/// Two entries with the same identity are the same card and [`dedupe_gpus`] keeps one of them. An adapter
/// that carries neither is never merged with another, because a name and a memory size are not unique.
fn identity_key(g: &GpuInfo) -> Option<String> {
    if let Some(bus) = g.pci_bus_id.as_deref().and_then(normalize_pci_bus_id) {
        return Some(format!("pci:{bus}"));
    }
    g.uuid
        .as_deref()
        .map(|u| u.trim().to_ascii_lowercase())
        .filter(|u| !u.is_empty())
        .map(|u| format!("uuid:{u}"))
}

/// Fill what `into` does not know from `from`, keeping the facts the first source reported: the name
/// `nvidia-smi` gives is the marketing name, and its free-VRAM figure is the live one.
fn merge_adapter(into: &mut GpuInfo, from: &GpuInfo) {
    if into.vram_total_mib.is_none() {
        into.vram_total_mib = from.vram_total_mib;
    }
    if into.vram_free_mib.is_none() {
        into.vram_free_mib = from.vram_free_mib;
    }
    if into.driver_version.is_none() {
        into.driver_version = from.driver_version.clone();
    }
    if into.compute_capability.is_none() {
        into.compute_capability = from.compute_capability.clone();
    }
    if into.pci_bus_id.is_none() {
        into.pci_bus_id = from.pci_bus_id.as_deref().and_then(normalize_pci_bus_id);
    }
    if into.uuid.is_none() {
        into.uuid = from.uuid.clone();
    }
}

/// One entry per card, however many sources described it.
///
/// Entries with the same identity ([`identity_key`]: PCI bus id, else UUID) are merged in the order they
/// arrived, so the first source's facts win and the rest only fill gaps. Two different cards stay two,
/// even when they carry the same marketing name and the same memory size.
pub fn dedupe_gpus(gpus: Vec<GpuInfo>) -> Vec<GpuInfo> {
    let mut out: Vec<GpuInfo> = Vec::with_capacity(gpus.len());
    for g in gpus {
        let key = identity_key(&g);
        let found = key.as_deref().and_then(|key| out.iter().position(|seen| identity_key(seen).as_deref() == Some(key)));
        match found {
            Some(at) => merge_adapter(&mut out[at], &g),
            None => out.push(g),
        }
    }
    out
}

/// The note that says how the non-`nvidia-smi` source contributed. The field name and the wording are the
/// platform's own: there is no display-adapter registry on Linux, and no sysfs on Windows.
#[cfg(windows)]
fn adapters_note(added: usize, merged: usize) -> ProbeNote {
    note(
        "gpus.registry",
        if added > 0 { NoteLevel::Degraded } else { NoteLevel::Ok },
        &format!(
            "display adapters added {added} present adapter(s); {merged} adapter(s) were already described by nvidia-smi \
             (name, driver/VRAM size; free VRAM only where a tool reports it)"
        ),
    )
}

#[cfg(not(windows))]
fn adapters_note(added: usize, merged: usize) -> ProbeNote {
    note(
        "gpus.sysfs",
        if added > 0 { NoteLevel::Degraded } else { NoteLevel::Ok },
        &format!(
            "sysfs DRM adapters added {added} card(s); {merged} adapter(s) were already described by nvidia-smi \
             (name from the PCI id, VRAM size where the driver exposes it; free VRAM only from rocm-smi)"
        ),
    )
}

/// The physical cores of this PC, or the logical processors when the system will not say. An engine's "all cores" is this
/// number: two threads on the two hardware threads of one core only fight over that core. The registry-free native call on
/// Windows, [`std::thread::available_parallelism`] (logical processors) everywhere else.
pub fn physical_cores() -> u32 {
    #[cfg(windows)]
    if let Some(n) = win::cpu().and_then(|c| c.physical_cores).filter(|n| *n > 0) {
        return n;
    }
    std::thread::available_parallelism().map_or(1, |n| n.get() as u32)
}

fn note(field: &str, level: NoteLevel, detail: &str) -> ProbeNote {
    ProbeNote { field: field.into(), level, detail: detail.into() }
}

struct Raw {
    smi: Result<(String, bool), String>,
    smi_header: Result<String, String>,
}

struct NativeSystem {
    cpu: Option<CpuInfo>,
    memory: Option<MemoryInfo>,
    os: Option<OsInfo>,
    adapters: Vec<GpuInfo>,
    volumes: Vec<VolumeInfo>,
}

fn native_system(notes: &mut Vec<ProbeNote>) -> NativeSystem {
    let memory = native_memory();
    notes.push(match &memory {
        Some(_) => note("memory", NoteLevel::Ok, memory_source()),
        None => note("memory", NoteLevel::Missing, "the operating system did not answer the memory query"),
    });

    let cpu = match native_cpu() {
        Some(c) => {
            notes.push(note("cpu", NoteLevel::Ok, cpu_source()));
            Some(c)
        }
        None => {
            notes.push(note("cpu", NoteLevel::Degraded, if cfg!(windows) { "registry unavailable; name from PROCESSOR_IDENTIFIER, no core split" } else { "the operating system did not name the CPU; logical core count only" }));
            env_cpu()
        }
    };

    let os = match native_os() {
        Some(o) => {
            notes.push(note("os", NoteLevel::Ok, os_source()));
            Some(o)
        }
        None => match ver_fallback() {
            Some(o) => {
                notes.push(note("os", NoteLevel::Degraded, "from `ver`"));
                Some(o)
            }
            None => {
                notes.push(note("os", NoteLevel::Missing, "the operating system did not answer the OS query"));
                None
            }
        },
    };

    let adapters = native_adapters();
    let volumes = native_volumes();
    notes.push(if volumes.is_empty() {
        note("volumes", NoteLevel::Missing, "could not list drives")
    } else {
        note("volumes", NoteLevel::Ok, volumes_source())
    });
    NativeSystem { cpu, memory, os, adapters, volumes }
}

#[cfg(windows)]
fn memory_source() -> &'static str {
    "GlobalMemoryStatusEx"
}
#[cfg(all(unix, not(target_os = "macos")))]
fn memory_source() -> &'static str {
    "/proc/meminfo"
}
#[cfg(target_os = "macos")]
fn memory_source() -> &'static str {
    "sysctl hw.memsize"
}
#[cfg(not(any(windows, unix)))]
fn memory_source() -> &'static str {
    "the operating system memory query"
}

#[cfg(windows)]
fn cpu_source() -> &'static str {
    "registry CentralProcessor + GetLogicalProcessorInformationEx"
}
#[cfg(all(unix, not(target_os = "macos")))]
fn cpu_source() -> &'static str {
    "/proc/cpuinfo + sysconf"
}
#[cfg(target_os = "macos")]
fn cpu_source() -> &'static str {
    "sysctl machdep.cpu"
}
#[cfg(not(any(windows, unix)))]
fn cpu_source() -> &'static str {
    "the operating system CPU query"
}

#[cfg(windows)]
fn os_source() -> &'static str {
    "registry CurrentVersion"
}
#[cfg(unix)]
fn os_source() -> &'static str {
    "/etc/os-release and uname"
}
#[cfg(not(any(windows, unix)))]
fn os_source() -> &'static str {
    "the operating system query"
}

#[cfg(windows)]
fn volumes_source() -> &'static str {
    "local fixed and removable drives (GetLogicalDrives + GetDiskFreeSpaceEx)"
}
#[cfg(unix)]
fn volumes_source() -> &'static str {
    "the root volume (statvfs); other mounts are not listed yet"
}
#[cfg(not(any(windows, unix)))]
fn volumes_source() -> &'static str {
    "the operating system volume query"
}

#[cfg(windows)]
fn native_cpu() -> Option<CpuInfo> {
    win::cpu()
}
#[cfg(all(unix, not(target_os = "macos")))]
fn native_cpu() -> Option<CpuInfo> {
    let logical = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);
    let text = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    let mut name: Option<String> = None;
    let mut physical_ids = std::collections::BTreeSet::new();
    let mut core_ids: std::collections::BTreeSet<(String, String)> = std::collections::BTreeSet::new();
    let mut seen_cpu = 0u32;
    let mut phys = String::new();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "model name" | "Hardware" | "Model" if name.is_none() && !v.is_empty() => name = Some(v.to_string()),
            "processor" => seen_cpu += 1,
            "physical id" => phys = v.to_string(),
            "core id" => {
                core_ids.insert((phys.clone(), v.to_string()));
                physical_ids.insert(phys.clone());
            }
            _ => {}
        }
    }
    let logical = if seen_cpu > 0 { seen_cpu } else { logical };
    let physical = if !core_ids.is_empty() { Some(core_ids.len() as u32) } else if !physical_ids.is_empty() { None } else { None };
    Some(CpuInfo { name: name.unwrap_or_else(|| "unknown CPU".into()), physical_cores: physical, logical_cores: logical, max_mhz: cpu_max_mhz(&text) })
}

#[cfg(all(unix, not(target_os = "macos")))]
fn cpu_max_mhz(cpuinfo: &str) -> Option<u32> {
    let mut best: Option<u32> = None;
    for line in cpuinfo.lines() {
        if let Some(v) = line.split_once(':').map(|(_, v)| v.trim()) {
            if let Ok(mhz) = v.parse::<f64>() {
                if line.starts_with("cpu MHz") {
                    let m = mhz.round() as u32;
                    best = Some(best.map_or(m, |b: u32| b.max(m)));
                }
            }
        }
    }
    best
}

#[cfg(target_os = "macos")]
fn native_cpu() -> Option<CpuInfo> {
    let logical = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);
    let name = crate::util::run_with_timeout("sysctl", &["-n", "machdep.cpu.brand_string"], Duration::from_millis(500)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let physical = crate::util::run_with_timeout("sysctl", &["-n", "hw.physicalcpu"], Duration::from_millis(500)).ok().and_then(|s| s.trim().parse().ok());
    Some(CpuInfo { name: name.unwrap_or_else(|| "unknown CPU".into()), physical_cores: physical, logical_cores: logical, max_mhz: None })
}

#[cfg(not(any(windows, unix)))]
fn native_cpu() -> Option<CpuInfo> {
    None
}
#[cfg(windows)]
fn native_os() -> Option<OsInfo> {
    win::os()
}
#[cfg(all(unix, not(target_os = "macos")))]
fn native_os() -> Option<OsInfo> {
    let text = std::fs::read_to_string("/etc/os-release").ok()?;
    let mut name = String::new();
    let mut version: Option<String> = None;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("PRETTY_NAME=") { name = v.trim().trim_matches('"').to_string(); }
        if let Some(v) = line.strip_prefix("VERSION_ID=") { version = Some(v.trim().trim_matches('"').to_string()); }
    }
    if name.is_empty() { name = "Linux".into(); }
    let arch = std::env::consts::ARCH.to_string();
    Some(OsInfo { name, version, build: None, arch })
}

#[cfg(target_os = "macos")]
fn native_os() -> Option<OsInfo> {
    let name = crate::util::run_with_timeout("sw_vers", &["-productName"], Duration::from_millis(500)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "macOS".into());
    let version = crate::util::run_with_timeout("sw_vers", &["-productVersion"], Duration::from_millis(500)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let arch = std::env::consts::ARCH.to_string();
    Some(OsInfo { name, version, build: None, arch })
}

#[cfg(not(any(windows, unix)))]
fn native_os() -> Option<OsInfo> {
    None
}
#[cfg(windows)]
pub fn native_adapters() -> Vec<GpuInfo> {
    win::display_adapters()
}
#[cfg(all(unix, not(target_os = "macos")))]
pub fn native_adapters() -> Vec<GpuInfo> {
    // Linux: sysfs DRM cards (AMD/Intel, and NVIDIA when nvidia-smi is missing), with rocm-smi's
    // free-VRAM figures when the tool runs. A probe that cannot run simply contributes nothing.
    let free = linux::rocm_smi_free_mib();
    linux::sysfs_gpus(std::path::Path::new("/sys"), &free)
}
#[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
pub fn native_adapters() -> Vec<GpuInfo> {
    Vec::new()
}
#[cfg(windows)]
fn native_disk_number(letter: char) -> Option<u32> {
    win::disk_number(letter)
}
#[cfg(not(windows))]
fn native_disk_number(_letter: char) -> Option<u32> {
    None
}
#[cfg(windows)]
fn native_media(letter: char) -> Option<(MediaType, Option<String>)> {
    win::media_of_volume(letter)
}

/// How many fixed volumes one media source answered for.
///
/// A fixed volume's media type has two possible sources on Windows, and they are asked in a fixed order: the storage
/// stack itself (`IOCTL_STORAGE_QUERY_PROPERTY`: bus type, seek penalty, model) and `Get-PhysicalDisk`. A pass reports
/// how many fixed volumes it looked at and how many of them it could name, which is what
/// [`needs_physical_disks`] and [`media_note`] work from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct MediaPass {
    /// Fixed volumes with a drive letter: the ones a media type is read for.
    fixed: usize,
    /// Of those, the ones this pass named.
    resolved: usize,
}

impl MediaPass {
    /// The fixed volumes this pass left for the other source.
    fn unresolved(self) -> usize {
        self.fixed.saturating_sub(self.resolved)
    }
}

/// Whether `Get-PhysicalDisk` is worth a process at all: only a fixed volume the storage stack could not name needs
/// it (issue #201). A profile where the storage stack answered everything starts no PowerShell.
fn needs_physical_disks(first: MediaPass) -> bool {
    first.unresolved() > 0
}

#[cfg(windows)]
fn media_ioctl_pass(volumes: &mut [VolumeInfo]) -> MediaPass {
    media_from_storage_stack(volumes, native_media)
}

/// Unix has no storage-stack source for the media type yet (P1), so nothing is read and nothing is claimed: the pass
/// looks at no volume and the note says the field is missing rather than degraded.
#[cfg(not(windows))]
fn media_ioctl_pass(_volumes: &mut [VolumeInfo]) -> MediaPass {
    MediaPass::default()
}

/// First pass: ask the storage stack about every fixed volume. A driver that cannot name its media (no bus type, no
/// seek-penalty answer, an empty model) leaves the volume unresolved for the second pass; the model is kept either
/// way, since it is a fact about the disk and not a guess at its media.
#[cfg(any(windows, test))]
fn media_from_storage_stack(volumes: &mut [VolumeInfo], ioctl: impl Fn(char) -> Option<(MediaType, Option<String>)>) -> MediaPass {
    let mut pass = MediaPass::default();
    for v in volumes.iter_mut().filter(|v| v.fixed) {
        let Some(letter) = v.mount.chars().next() else { continue };
        pass.fixed += 1;
        let Some((media, model)) = ioctl(letter) else { continue };
        if let Some(model) = model.filter(|m| !m.trim().is_empty()) {
            v.disk_model = Some(model);
        }
        if media != MediaType::Unknown {
            v.media_type = media;
            pass.resolved += 1;
        }
    }
    pass
}

/// Second pass, and only over the volumes the first one left unknown: fill the media type from `Get-PhysicalDisk`,
/// joined through the disk number of the volume. A volume the storage stack already named keeps that answer, so the
/// two sources can never disagree and the slower one never overrides the faster one.
#[cfg(any(windows, test))]
fn media_from_physical_disks(
    volumes: &mut [VolumeInfo],
    disks: &std::collections::HashMap<u32, parse::DiskInfo>,
    disk_number: impl Fn(char) -> Option<u32>,
) -> MediaPass {
    let mut pass = MediaPass::default();
    for v in volumes.iter_mut().filter(|v| v.fixed) {
        let Some(letter) = v.mount.chars().next() else { continue };
        pass.fixed += 1;
        if v.media_type != MediaType::Unknown {
            continue;
        }
        let Some(disk) = disk_number(letter).and_then(|n| disks.get(&n)) else { continue };
        if let Some(model) = disk.model.clone().filter(|m| !m.trim().is_empty()) {
            v.disk_model = Some(model);
        }
        if disk.media_type != MediaType::Unknown {
            v.media_type = disk.media_type;
            pass.resolved += 1;
        }
    }
    pass
}

/// The `volumes.media_type` note. The storage stack answering is not a degradation: the note is `ok` when every fixed
/// volume got a media type, whichever source named it, and it names the source(s) that answered. It is `degraded` only
/// when a fixed volume really is still unknown, and `missing` when no fixed volume could be named at all. `why` is the
/// reason `Get-PhysicalDisk` could not be used, when it was started and could not help.
#[cfg(any(windows, test))]
fn media_note(first: MediaPass, second: MediaPass, why: Option<&str>) -> ProbeNote {
    let fixed = first.fixed.max(second.fixed);
    let named = first.resolved + second.resolved;
    let unknown = fixed.saturating_sub(named);
    if fixed == 0 {
        return note("volumes.media_type", NoteLevel::Ok, "no fixed volume to name; removable and network drives are not probed");
    }
    let level = if unknown == 0 { NoteLevel::Ok } else if named == 0 { NoteLevel::Missing } else { NoteLevel::Degraded };
    let mut detail = format!("the storage stack named {}/{fixed} fixed volume(s)", first.resolved);
    match why {
        Some(why) => detail.push_str(&format!("; {why}")),
        None if second.fixed == 0 => detail.push_str("; Get-PhysicalDisk was not needed"),
        None => detail.push_str(&format!(", Get-PhysicalDisk another {}", second.resolved)),
    }
    if unknown > 0 {
        detail.push_str(&format!("; {unknown} of them stay unknown"));
    }
    note("volumes.media_type", level, &detail)
}
fn nvidia_smi_candidates() -> Vec<String> {
    // Explicit override, also used by tests to simulate a machine without nvidia-smi.
    if let Some(p) = std::env::var_os("PLINTH_NVIDIA_SMI") {
        return vec![p.to_string_lossy().into_owned()];
    }
    #[cfg(windows)]
    let mut v = vec!["nvidia-smi".to_string()];
    #[cfg(not(windows))]
    let v = vec!["nvidia-smi".to_string()];
    // On Windows the driver also installs the tool under the system folders, where PATH may not reach; on Unix it is
    // on PATH or not installed, so no absolute guesses are made.
    #[cfg(windows)]
    {
        if let Ok(root) = std::env::var("SystemRoot") {
            v.push(format!(r"{root}\System32\nvidia-smi.exe"));
        }
        if let Ok(pf) = std::env::var("ProgramFiles") {
            v.push(format!(r"{pf}\NVIDIA Corporation\NVSMI\nvidia-smi.exe"));
        }
    }
    v
}

fn run_nvidia_smi(args: &[&str]) -> Result<String, String> {
    let mut last = String::new();
    for exe in nvidia_smi_candidates() {
        match crate::util::run_with_timeout(&exe, args, SOURCE_DEADLINE) {
            Ok(out) => return Ok(out),
            Err(e) => {
                last = e;
                // A timeout or a non-zero exit means the tool exists; do not try other paths.
                if !last.starts_with("cannot start") {
                    break;
                }
            }
        }
    }
    Err(last)
}

/// `compute_cap` needs a recent driver; an older one rejects the field, so retry without it.
fn query_nvidia_smi() -> Result<(String, bool), String> {
    const FULL: &str = "--query-gpu=name,memory.total,memory.free,driver_version,compute_cap,uuid,pci.bus_id";
    const BASIC: &str = "--query-gpu=name,memory.total,memory.free,driver_version,uuid,pci.bus_id";
    match run_nvidia_smi(&[FULL, "--format=csv,noheader,nounits"]) {
        Ok(s) => Ok((s, true)),
        Err(e) if e.contains("exited with") => run_nvidia_smi(&[BASIC, "--format=csv,noheader,nounits"]).map(|s| (s, false)),
        Err(e) => Err(e),
    }
}

fn run_powershell(script: &str) -> Result<String, String> {
    if !cfg!(windows) {
        return Err("not Windows".into());
    }
    let exe = std::env::var("PLINTH_POWERSHELL").unwrap_or_else(|_| "powershell.exe".into());
    crate::util::run_with_timeout(
        &exe,
        &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script],
        SOURCE_DEADLINE,
    )
}

fn env_cpu() -> Option<CpuInfo> {
    let logical = std::thread::available_parallelism().map(|n| n.get() as u32).ok()?;
    #[cfg(windows)]
    let name = std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_else(|_| "unknown CPU".into());
    #[cfg(not(windows))]
    let name = unix_cpu_name().unwrap_or_else(|| "unknown CPU".into());
    Some(CpuInfo { name, physical_cores: None, logical_cores: logical, max_mhz: None })
}

#[cfg(not(windows))]
fn unix_cpu_name() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = crate::util::run_with_timeout("sysctl", &["-n", "machdep.cpu.brand_string"], Duration::from_millis(500)).ok()?;
        let s = out.trim().to_string();
        return (!s.is_empty()).then_some(s);
    }
    #[allow(unreachable_code)]
    {
        let text = std::fs::read_to_string("/proc/cpuinfo").ok()?;
        for line in text.lines() {
            if let Some(v) = line.split_once(':').map(|(_, v)| v.trim()).filter(|v| !v.is_empty()) {
                let key = line.split(':').next().unwrap_or("").trim();
                if key == "model name" || key == "Hardware" || key == "Model" {
                    return Some(v.to_string());
                }
            }
        }
        None
    }
}

fn ver_fallback() -> Option<OsInfo> {
    if !cfg!(windows) {
        return None;
    }
    let out = crate::util::run_with_timeout("cmd.exe", &["/C", "ver"], Duration::from_millis(1000)).ok()?;
    parse::parse_ver(&out)
}

#[cfg(windows)]
fn native_memory() -> Option<MemoryInfo> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut st: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    st.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `st` is a correctly sized, initialised out struct.
    let ok = unsafe { GlobalMemoryStatusEx(&mut st) };
    (ok != 0).then_some(MemoryInfo { total_bytes: st.ullTotalPhys, free_bytes: st.ullAvailPhys })
}

#[cfg(all(unix, not(target_os = "macos")))]
fn native_memory() -> Option<MemoryInfo> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let (mut total_kib, mut free_kib) = (0u64, 0u64);
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        match (parts.next(), parts.next()) {
            (Some("MemTotal:"), Some(v)) => total_kib = v.parse().unwrap_or(0),
            (Some("MemAvailable:"), Some(v)) => free_kib = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    (total_kib > 0).then_some(MemoryInfo { total_bytes: total_kib * 1024, free_bytes: free_kib * 1024 })
}

#[cfg(target_os = "macos")]
fn native_memory() -> Option<MemoryInfo> {
    let total: u64 = crate::util::run_with_timeout("sysctl", &["-n", "hw.memsize"], Duration::from_millis(500)).ok()?.trim().parse().ok()?;
    let free_pages: u64 = crate::util::run_with_timeout("sysctl", &["-n", "hw.pagesize"], Duration::from_millis(500)).ok()?.trim().parse().ok()?;
    let _ = free_pages;
    (total > 0).then_some(MemoryInfo { total_bytes: total, free_bytes: total })
}

#[cfg(not(any(windows, unix)))]
fn native_memory() -> Option<MemoryInfo> {
    None
}

// Drive types from GetDriveTypeW. Never ask mapped network drives for capacity
// or metadata: a disconnected mapping can block while Windows reconnects it.
#[cfg(any(windows, test))]
const DRIVE_REMOVABLE: u32 = 2;
#[cfg(any(windows, test))]
const DRIVE_FIXED: u32 = 3;

#[cfg(any(windows, test))]
fn read_local_windows_volumes<T>(
    mask: u32,
    mut classify: impl FnMut(&[u16]) -> u32,
    mut read: impl FnMut(&str, &[u16], u32) -> Option<T>,
) -> Vec<T> {
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let mount = format!("{letter}:\\");
        let wide: Vec<u16> = mount.encode_utf16().chain(std::iter::once(0)).collect();
        let kind = classify(&wide);
        if !matches!(kind, DRIVE_FIXED | DRIVE_REMOVABLE) {
            continue;
        }
        if let Some(volume) = read(&mount, &wide, kind) {
            out.push(volume);
        }
    }
    out
}

#[cfg(windows)]
fn native_volumes() -> Vec<VolumeInfo> {
    use std::path::Path;
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};

    // SAFETY: plain Win32 calls with valid, NUL-terminated buffers.
    let mask = unsafe { GetLogicalDrives() };
    read_local_windows_volumes(mask, |wide| unsafe { GetDriveTypeW(wide.as_ptr()) }, |mount, wide, kind| {
        let (Ok(total), Ok(free)) = (fs4::total_space(Path::new(mount)), fs4::available_space(Path::new(mount))) else {
            return None; // empty card reader
        };
        if total == 0 {
            return None;
        }
        let mut label = [0u16; 261];
        let mut fsname = [0u16; 261];
        let ok = unsafe {
            GetVolumeInformationW(
                wide.as_ptr(),
                label.as_mut_ptr(),
                label.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fsname.as_mut_ptr(),
                fsname.len() as u32,
            )
        };
        let from_wide = |b: &[u16]| {
            let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
            let s = String::from_utf16_lossy(&b[..n]);
            (!s.is_empty()).then_some(s)
        };
        Some(VolumeInfo {
            mount: mount.to_owned(),
            label: if ok != 0 { from_wide(&label) } else { None },
            filesystem: if ok != 0 { from_wide(&fsname) } else { None },
            total_bytes: total,
            free_bytes: free,
            media_type: MediaType::Unknown,
            disk_model: None,
            fixed: kind == DRIVE_FIXED,
        })
    })
}

#[cfg(unix)]
fn native_volumes() -> Vec<VolumeInfo> {
    // P0: the root volume only. The Windows probe enumerates drives; the Unix equivalent (mount table walk) is P1.
    let root = std::path::Path::new("/");
    let (Ok(total), Ok(free)) = (fs4::total_space(root), fs4::available_space(root)) else { return Vec::new() };
    if total == 0 { return Vec::new(); }
    vec![VolumeInfo {
        mount: "/".into(),
        label: None,
        filesystem: None,
        total_bytes: total,
        free_bytes: free,
        media_type: MediaType::Unknown,
        disk_model: None,
        fixed: true,
    }]
}

#[cfg(not(any(windows, unix)))]
fn native_volumes() -> Vec<VolumeInfo> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu(name: &str, integrated: bool, virtual_display: bool, vram_total_mib: Option<u64>) -> GpuInfo {
        GpuInfo {
            name: name.into(),
            vendor: GpuVendor::Other,
            integrated,
            virtual_display,
            vram_total_mib,
            vram_free_mib: None,
            driver_version: None,
            compute_capability: None,
            pci_bus_id: None,
            uuid: None,
            source: GpuSource::Registry,
        }
    }

    fn radeon() -> GpuInfo {
        gpu("AMD Radeon RX 7900 XT", false, false, Some(20_480))
    }

    fn virtual_monitor(vram: Option<u64>) -> GpuInfo {
        gpu("Virtual Display", false, true, vram)
    }

    fn name_of(gpus: &[GpuInfo]) -> Option<String> {
        select_primary_gpu(gpus).map(|g| g.name.clone())
    }

    #[test]
    fn windows_volume_discovery_never_reads_remote_or_unavailable_volume_data() {
        let mask = [b'C', b'U', b'X', b'Y', b'Z']
            .into_iter()
            .fold(0, |mask, letter| mask | (1u32 << (letter - b'A')));
        let mut classified = Vec::new();
        let mut read = Vec::new();
        let volumes = read_local_windows_volumes(mask, |wide| {
            assert_eq!(&wide[1..], &[b':' as u16, b'\\' as u16, 0]);
            let letter = wide[0] as u8;
            classified.push(letter);
            match letter {
                b'C' => DRIVE_FIXED,
                b'U' => DRIVE_REMOVABLE,
                b'X' | b'Y' => 4, // DRIVE_REMOTE, even if it would reconnect on access.
                b'Z' => 1,        // DRIVE_NO_ROOT_DIR.
                _ => unreachable!(),
            }
        }, |mount, _, kind| {
            read.push(mount.to_owned());
            (kind == DRIVE_FIXED).then(|| mount.to_owned())
        });
        assert_eq!(classified.as_slice(), b"CUXYZ");
        assert_eq!(read, ["C:\\", "U:\\"]);
        assert_eq!(volumes, ["C:\\"]);
    }

    #[test]
    fn a_real_card_beat_a_virtual_display_with_more_memory() {
        // the shape of issue #60: the virtual screen claims more memory than the card itself
        let gpus = [virtual_monitor(Some(32_768)), radeon()];
        assert_eq!(name_of(&gpus).as_deref(), Some("AMD Radeon RX 7900 XT"));
    }

    #[test]
    fn a_real_card_with_unreadable_memory_still_beats_a_virtual_display() {
        // `None` used to compare as 0: whichever adapter the enumeration listed first won, or the virtual one did
        let card = gpu("AMD Radeon RX 7900 XT", false, false, None);
        let gpus = [virtual_monitor(Some(8_192)), card.clone()];
        assert_eq!(select_primary_gpu(&gpus), Some(&card));
    }

    #[test]
    fn an_integrated_adapter_beats_a_virtual_display() {
        let igpu = gpu("Intel(R) UHD Graphics 770", true, false, Some(128));
        let gpus = [virtual_monitor(Some(16_384)), igpu.clone()];
        assert_eq!(select_primary_gpu(&gpus), Some(&igpu));
    }

    #[test]
    fn a_lone_virtual_display_is_still_selected_and_stays_marked() {
        let gpus = [virtual_monitor(Some(4_096))];
        let picked = select_primary_gpu(&gpus).expect("a profile with one adapter names it");
        assert!(picked.virtual_display);
        // but no memory estimate may be taken from it
        let profile = HardwareProfile {
            cpu: None,
            memory: None,
            gpus: gpus.to_vec(),
            cuda_driver_version: None,
            volumes: vec![],
            os: None,
            summary: HardwareSummary::default(),
            notes: vec![],
            probe_ms: 0,
        };
        assert!(profile.best_gpu().is_none());
    }

    #[test]
    fn the_real_card_with_the_most_memory_wins() {
        let gpus = [
            gpu("NVIDIA GeForce RTX 4090", false, false, Some(24_563)),
            gpu("AMD Radeon RX 7900 XT", false, false, Some(20_480)),
            gpu("NVIDIA GeForce RTX 3060", false, false, Some(12_288)),
        ];
        assert_eq!(name_of(&gpus).as_deref(), Some("NVIDIA GeForce RTX 4090"));
    }

    #[test]
    fn a_tie_resolves_the_same_way_whichever_order_the_enumeration_gave() {
        let a = gpu("AMD Radeon RX 7900 XT", false, false, Some(20_480));
        let b = gpu("NVIDIA GeForce RTX 4090", false, false, Some(20_480));
        let forwards = [a.clone(), b.clone()];
        let backwards = [b.clone(), a.clone()];
        let (first, second) = (name_of(&forwards), name_of(&backwards));
        assert_eq!(first, second, "the same adapters in another order must name the same card");
        assert_eq!(first.as_deref(), Some("AMD Radeon RX 7900 XT"), "the name breaks the tie, ascending");
        // a card that reports its memory also wins a tie against one that does not
        let known = gpu("Radeon Pro W7900", false, false, Some(1));
        let unknown = gpu("Radeon Pro W7800", false, false, None);
        assert_eq!(name_of(&[unknown.clone(), known.clone()]), Some(known.name.clone()));
        assert_eq!(name_of(&[known, unknown]), Some("Radeon Pro W7900".to_string()));
    }

    #[test]
    fn best_gpu_is_the_discrete_real_card() {
        let mut profile = HardwareProfile {
            cpu: None,
            memory: None,
            gpus: vec![virtual_monitor(Some(65_536)), gpu("Intel(R) UHD Graphics 770", true, false, Some(128)), radeon()],
            cuda_driver_version: None,
            volumes: vec![],
            os: None,
            summary: HardwareSummary::default(),
            notes: vec![],
            probe_ms: 0,
        };
        assert_eq!(profile.best_gpu().map(|g| g.name.as_str()), Some("AMD Radeon RX 7900 XT"));
        // integrated-only machine: no card for an estimate, as before
        profile.gpus.retain(|g| g.integrated || g.virtual_display);
        assert!(profile.best_gpu().is_none());
        assert!(select_primary_gpu(&profile.gpus).is_some_and(|g| g.integrated));
    }

    #[test]
    fn a_pci_bus_id_is_normalised_to_the_form_both_sources_use() {
        // nvidia-smi prints an 8-digit domain, sysfs names the folder with four
        assert_eq!(normalize_pci_bus_id("00000000:01:00.0").as_deref(), Some("0000:01:00.0"));
        assert_eq!(normalize_pci_bus_id("0000:01:00.0").as_deref(), Some("0000:01:00.0"));
        assert_eq!(normalize_pci_bus_id("0000:3A:1F.7").as_deref(), Some("0000:3a:1f.7"));
        // not a bus id: never turned into an identity that could merge two cards
        assert_eq!(normalize_pci_bus_id("device"), None);
        assert_eq!(normalize_pci_bus_id(""), None);
        assert_eq!(normalize_pci_bus_id("0000:01:00"), None);
    }

    fn nvidia_smi_card(bus: Option<&str>, uuid: Option<&str>) -> GpuInfo {
        GpuInfo {
            name: "NVIDIA GeForce RTX 4080 SUPER".into(),
            vendor: GpuVendor::Nvidia,
            integrated: false,
            virtual_display: false,
            vram_total_mib: Some(32_760),
            vram_free_mib: Some(30_736),
            driver_version: Some("617.42".into()),
            compute_capability: Some("8.9".into()),
            pci_bus_id: bus.map(|b| normalize_pci_bus_id(b).unwrap()),
            uuid: uuid.map(str::to_string),
            source: GpuSource::NvidiaSmi,
        }
    }

    fn sysfs_card(bus: Option<&str>) -> GpuInfo {
        GpuInfo {
            name: "NVIDIA (PCI 10de:2702)".into(),
            vendor: GpuVendor::Nvidia,
            integrated: false,
            virtual_display: false,
            vram_total_mib: Some(32_760),
            vram_free_mib: None,
            driver_version: None,
            compute_capability: None,
            pci_bus_id: bus.map(|b| normalize_pci_bus_id(b).unwrap()),
            uuid: None,
            source: GpuSource::Sysfs,
        }
    }

    #[test]
    fn one_card_seen_by_two_sources_is_listed_once_with_its_compute_capability() {
        // the shape of issue #87: nvidia-smi and sysfs each see the GPU, and they spell the domain differently
        let gpus = dedupe_gpus(vec![nvidia_smi_card(Some("00000000:01:00.0"), Some("GPU-cc02")), sysfs_card(Some("0000:01:00.0"))]);
        assert_eq!(gpus.len(), 1, "{gpus:?}");
        let g = &gpus[0];
        assert_eq!(g.name, "NVIDIA GeForce RTX 4080 SUPER", "the marketing name wins over the PCI name");
        assert_eq!(g.compute_capability.as_deref(), Some("8.9"), "the fact only one source has is kept");
        assert_eq!(g.vram_free_mib, Some(30_736));
        assert_eq!(g.driver_version.as_deref(), Some("617.42"));
        assert_eq!(g.pci_bus_id.as_deref(), Some("0000:01:00.0"));
        assert_eq!(g.source, GpuSource::NvidiaSmi);
        // the same card from the other side is merged too, whichever source came first
        let reversed = dedupe_gpus(vec![sysfs_card(Some("0000:01:00.0")), nvidia_smi_card(Some("00000000:01:00.0"), None)]);
        assert_eq!(reversed.len(), 1, "{reversed:?}");
        assert_eq!(reversed[0].compute_capability.as_deref(), Some("8.9"));
        assert_eq!(reversed[0].vram_free_mib, Some(30_736));
    }

    #[test]
    fn the_uuid_is_the_identity_when_no_source_reports_a_bus_id() {
        let smi = nvidia_smi_card(None, Some("GPU-cc020599"));
        let mut second_source = sysfs_card(None);
        second_source.uuid = Some("gpu-CC020599".into());
        let gpus = dedupe_gpus(vec![smi, second_source]);
        assert_eq!(gpus.len(), 1, "{gpus:?}");
        assert_eq!(gpus[0].uuid.as_deref(), Some("GPU-cc020599"));
        assert_eq!(gpus[0].compute_capability.as_deref(), Some("8.9"));
    }

    #[test]
    fn two_different_cards_stay_two_even_when_they_look_alike() {
        // a dual-GPU PC: the same model twice, on two slots, is two cards
        let gpus = dedupe_gpus(vec![
            nvidia_smi_card(Some("00000000:01:00.0"), Some("GPU-aa")),
            nvidia_smi_card(Some("00000000:21:00.0"), Some("GPU-bb")),
        ]);
        assert_eq!(gpus.len(), 2, "{gpus:?}");
        assert_eq!(gpus[0].pci_bus_id.as_deref(), Some("0000:01:00.0"));
        assert_eq!(gpus[1].pci_bus_id.as_deref(), Some("0000:21:00.0"));
        // and an adapter with no identity is never merged with another one
        let mut anonymous = radeon();
        anonymous.pci_bus_id = None;
        let mut twin = radeon();
        twin.pci_bus_id = None;
        assert_eq!(dedupe_gpus(vec![anonymous, twin]).len(), 2);
    }

    #[test]
    fn a_profile_written_before_the_identity_fields_existed_still_reads() {
        let json = r#"{"name":"AMD Radeon RX 7900 XT","vendor":"amd","integrated":false,"vram_total_mib":20480,
                       "vram_free_mib":null,"driver_version":null,"compute_capability":null,"source":"registry"}"#;
        let g: GpuInfo = serde_json::from_str(json).unwrap();
        assert!(g.pci_bus_id.is_none() && g.uuid.is_none());
        assert!(!g.virtual_display);
        let round = serde_json::to_string(&g).unwrap();
        assert!(round.contains("\"virtual_display\":false"));
    }

    fn volume(mount: &str, media: MediaType, fixed: bool) -> VolumeInfo {
        VolumeInfo { mount: mount.into(), label: None, filesystem: Some("NTFS".into()), total_bytes: 1, free_bytes: 1, media_type: media, disk_model: None, fixed }
    }

    #[test]
    fn the_storage_stack_answers_first_and_nothing_else_starts_powershell() {
        // issue #201: on a machine whose disks the storage stack knows, `Get-PhysicalDisk` must not run at all
        let mut volumes = vec![
            volume("C:\\", MediaType::Unknown, true),
            volume("D:\\", MediaType::Unknown, true),
            volume("E:\\", MediaType::Unknown, false),
        ];
        let asked = std::cell::RefCell::new(Vec::new());
        let first = media_from_storage_stack(&mut volumes, |letter| {
            asked.borrow_mut().push(letter);
            Some((MediaType::Nvme, Some(format!("SN850X {letter}"))))
        });
        assert_eq!(asked.borrow().as_slice(), ['C', 'D'], "one fixed volume each; the removable one is not probed");
        assert_eq!(first, MediaPass { fixed: 2, resolved: 2 });
        assert!(!needs_physical_disks(first), "every fixed volume is named, so the PowerShell probe is skipped");
        assert_eq!(volumes[0].media_type, MediaType::Nvme);
        assert_eq!(volumes[0].disk_model.as_deref(), Some("SN850X C"));
        assert_eq!(volumes[2].media_type, MediaType::Unknown, "a removable drive is left alone");
        // and the note says the data came from the storage stack without calling that a degradation
        let n = media_note(first, MediaPass::default(), None);
        assert_eq!((n.field.as_str(), n.level), ("volumes.media_type", NoteLevel::Ok), "{}", n.detail);
        assert!(n.detail.contains("named 2/2"), "{}", n.detail);
        assert!(n.detail.contains("Get-PhysicalDisk was not needed"), "{}", n.detail);
    }

    #[test]
    fn powershell_is_asked_only_about_the_volume_the_storage_stack_could_not_name() {
        let mut volumes = vec![volume("C:\\", MediaType::Unknown, true), volume("D:\\", MediaType::Unknown, true)];
        // C answers through its bus type; D's driver says nothing at all
        let first = media_from_storage_stack(&mut volumes, |l| (l == 'C').then(|| (MediaType::Nvme, Some("WD SN740".into()))));
        assert_eq!(first, MediaPass { fixed: 2, resolved: 1 });
        assert!(needs_physical_disks(first), "one volume is left for Get-PhysicalDisk");
        // Get-PhysicalDisk knows both disks; only the unresolved one may be filled from it
        let mut disks = std::collections::HashMap::new();
        disks.insert(0u32, parse::DiskInfo { media_type: MediaType::Hdd, model: Some("from powershell".into()) });
        disks.insert(1u32, parse::DiskInfo { media_type: MediaType::Ssd, model: Some("ST2000DM008".into()) });
        let second = media_from_physical_disks(&mut volumes, &disks, |l| Some(if l == 'C' { 0 } else { 1 }));
        assert_eq!(second, MediaPass { fixed: 2, resolved: 1 });
        assert_eq!(volumes[0].media_type, MediaType::Nvme, "the first source's answer stands");
        assert_eq!(volumes[0].disk_model.as_deref(), Some("WD SN740"));
        assert_eq!(volumes[1].media_type, MediaType::Ssd);
        assert_eq!(volumes[1].disk_model.as_deref(), Some("ST2000DM008"));
        // two sources, every volume named: still `ok`, and the note names both
        let n = media_note(first, second, None);
        assert_eq!(n.level, NoteLevel::Ok, "{}", n.detail);
        assert!(n.detail.contains("named 1/2"), "{}", n.detail);
        assert!(n.detail.contains("Get-PhysicalDisk another 1"), "{}", n.detail);
    }

    #[test]
    fn a_driver_that_reports_no_media_leaves_the_volume_for_powershell() {
        let mut volumes = vec![volume("C:\\", MediaType::Unknown, true)];
        let first = media_from_storage_stack(&mut volumes, |_| Some((MediaType::Unknown, Some("USB enclosure".into()))));
        assert_eq!(first, MediaPass { fixed: 1, resolved: 0 });
        assert!(needs_physical_disks(first), "an unnamed media type is not an answer");
        assert_eq!(volumes[0].disk_model.as_deref(), Some("USB enclosure"), "the model is still a fact worth keeping");
        assert_eq!(volumes[0].media_type, MediaType::Unknown, "no media type is invented");
    }

    #[test]
    fn a_volume_no_source_can_name_is_reported_honestly() {
        let mut volumes = vec![volume("C:\\", MediaType::Unknown, true), volume("D:\\", MediaType::Unknown, true)];
        let first = media_from_storage_stack(&mut volumes, |l| (l == 'C').then(|| (MediaType::Nvme, None)));
        let why = "Get-PhysicalDisk unavailable: powershell.exe timed out after 1700 ms";
        let n = media_note(first, MediaPass::default(), Some(why));
        assert_eq!(n.level, NoteLevel::Degraded, "one fixed volume is still unknown: {}", n.detail);
        assert!(n.detail.contains("timed out"), "{}", n.detail);
        assert!(n.detail.contains("1 of them stay unknown"), "{}", n.detail);
        // nothing named at all: the field is missing, not merely degraded
        let n = media_note(MediaPass { fixed: 2, resolved: 0 }, MediaPass::default(), Some(why));
        assert_eq!(n.level, NoteLevel::Missing, "{}", n.detail);
        // and a machine with no fixed volume (card readers, shares) does not claim a missing media type
        let n = media_note(MediaPass::default(), MediaPass::default(), None);
        assert_eq!(n.level, NoteLevel::Ok, "{}", n.detail);
    }

    #[cfg(not(windows))]
    #[test]
    fn the_linux_notes_name_linux_sources_not_windows_ones() {
        let note = adapters_note(1, 0);
        assert_eq!(note.field, "gpus.sysfs", "there is no display-adapter registry on Linux");
        assert!(note.detail.contains("sysfs"), "{}", note.detail);
        for word in ["registry", "Get-PhysicalDisk", "Windows", "IOCTL"] {
            assert!(!note.detail.contains(word), "the Linux note names {word}: {}", note.detail);
        }
        assert!(!volumes_source().contains("P1"), "a user-facing note does not carry a planning label: {}", volumes_source());
    }
}

/// CPU label only, without a new GPU inventory or subprocess probes.
pub fn cpu_label() -> Option<String> {
    native_cpu().map(|cpu| cpu.name)
}
