//! GPU numbers, in order of preference:
//!
//! 1. **NVML** (`nvml.dll`, loaded at run time by `nvml-wrapper` from the driver's own folders, by full path — see
//!    [`crate::nvml`]): a few direct calls per GPU per
//!    sample, no process. This is what `nvidia-smi` itself uses.
//! 2. **One long-running `nvidia-smi -lms`** child that prints a CSV line per GPU every interval;
//!    a reader thread keeps the latest values. Never one process per sample.
//! 3. **Windows performance counters** (PDH `GPU Adapter Memory` and `GPU Engine`), the same data
//!    Task Manager shows, for AMD, Intel and other adapters: dedicated memory in use and utilisation.
//!    There is no temperature, power or memory-controller figure there, and the total memory is
//!    only known when the PC has exactly one such adapter (from the hardware probe).
//!
//! A source that cannot start is skipped; with none, samples have an empty `gpus` list.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::types::GpuSample;

/// Which source to use. `Auto` tries them in the order above.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GpuMode {
    #[default]
    Auto,
    Nvml,
    NvidiaSmi,
    Pdh,
    /// No GPU sampling at all.
    Off,
}

pub trait GpuSource: Send {
    fn name(&self) -> &'static str;
    fn sample(&mut self) -> Vec<GpuSample>;
    /// False when the source stopped working (the child exited); the sampler then looks for another.
    fn alive(&mut self) -> bool {
        true
    }
}

/// Starts the best working source for `mode`.
pub fn detect(mode: GpuMode, interval: Duration) -> Option<Box<dyn GpuSource>> {
    let try_nvml = matches!(mode, GpuMode::Auto | GpuMode::Nvml);
    let try_smi = matches!(mode, GpuMode::Auto | GpuMode::NvidiaSmi);
    let try_pdh = matches!(mode, GpuMode::Auto | GpuMode::Pdh);
    if try_nvml {
        if let Some(s) = NvmlSource::open() {
            return Some(Box::new(s));
        }
    }
    if try_smi {
        if let Some(s) = SmiSource::spawn(interval) {
            return Some(Box::new(s));
        }
    }
    if try_pdh {
        if let Some(s) = PdhSource::open() {
            return Some(Box::new(s));
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// NVML

/// The NVML source. Windows only for P0: on Unix `crate::nvml::open` answers nothing, so the source never
/// opens and `detect` falls through to `nvidia-smi` (see `crate::nvml`).
#[cfg(windows)]
pub struct NvmlSource {
    nvml: nvml_wrapper::Nvml,
    names: Vec<String>,
}

#[cfg(not(windows))]
pub struct NvmlSource;

#[cfg(windows)]
impl NvmlSource {
    pub fn open() -> Option<Self> {
        // by full path from the driver's folders: a bare name is resolved through this application's folder before the system folders,
        // and a sampler is no better a way in than a preview
        let (nvml, _path) = crate::nvml::open()?;
        let n = nvml.device_count().ok()?;
        if n == 0 {
            return None;
        }
        let names = (0..n).map(|i| nvml.device_by_index(i).ok().and_then(|d| d.name().ok()).unwrap_or_else(|| format!("GPU {i}"))).collect();
        Some(Self { nvml, names })
    }
}

#[cfg(not(windows))]
impl NvmlSource {
    pub fn open() -> Option<Self> {
        None
    }
}

#[cfg(windows)]
impl GpuSource for NvmlSource {
    fn name(&self) -> &'static str {
        "nvml"
    }

    fn sample(&mut self) -> Vec<GpuSample> {
        use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
        const MIB: u64 = 1024 * 1024;
        let mut out = Vec::new();
        for (i, name) in self.names.iter().enumerate() {
            let Ok(d) = self.nvml.device_by_index(i as u32) else { continue };
            let mem = d.memory_info().ok();
            let util = d.utilization_rates().ok();
            out.push(GpuSample {
                index: i as u32,
                name: name.clone(),
                source: "nvml".into(),
                vram_used_mib: mem.as_ref().map(|m| m.used / MIB),
                vram_total_mib: mem.as_ref().map(|m| m.total / MIB),
                gpu_util_percent: util.as_ref().map(|u| u.gpu as f32),
                mem_util_percent: util.as_ref().map(|u| u.memory as f32),
                temperature_c: d.temperature(TemperatureSensor::Gpu).ok().map(|t| t as f32),
                power_w: d.power_usage().ok().map(|mw| mw as f32 / 1000.0),
            });
        }
        out
    }
}

#[cfg(not(windows))]
impl GpuSource for NvmlSource {
    fn name(&self) -> &'static str {
        "nvml"
    }

    fn sample(&mut self) -> Vec<GpuSample> {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------------------------
// nvidia-smi -lms

pub const SMI_FIELDS: &str = "index,name,memory.used,memory.total,utilization.gpu,utilization.memory,temperature.gpu,power.draw";

/// One CSV line of `nvidia-smi --query-gpu=<SMI_FIELDS> --format=csv,noheader,nounits`.
/// `[N/A]` and `[Not Supported]` become `None`.
pub fn parse_smi_line(line: &str) -> Option<GpuSample> {
    let f: Vec<&str> = line.split(',').map(str::trim).collect();
    if f.len() < 8 {
        return None;
    }
    let num = |s: &str| s.parse::<f64>().ok();
    Some(GpuSample {
        index: f[0].parse().ok()?,
        name: f[1].to_string(),
        source: "nvidia-smi".into(),
        vram_used_mib: num(f[2]).map(|v| v as u64),
        vram_total_mib: num(f[3]).map(|v| v as u64),
        gpu_util_percent: num(f[4]).map(|v| v as f32),
        mem_util_percent: num(f[5]).map(|v| v as f32),
        temperature_c: num(f[6]).map(|v| v as f32),
        power_w: num(f[7]).map(|v| v as f32),
    })
}

struct SmiShared {
    latest: BTreeMap<u32, GpuSample>,
    updated: Option<Instant>,
}

pub struct SmiSource {
    child: Child,
    _job: Option<crate::job::JobObject>,
    shared: Arc<Mutex<SmiShared>>,
    interval: Duration,
}

impl SmiSource {
    /// Starts `nvidia-smi` once. It keeps running until this source is dropped, and it is in a job
    /// object, so it also ends when Plinth is killed.
    pub fn spawn(interval: Duration) -> Option<Self> {
        plinth_runtime::dialogs::no_system_error_dialogs();
        let ms = interval.as_millis().clamp(100, 60_000);
        let mut cmd = Command::new("nvidia-smi");
        cmd.args([&format!("--query-gpu={SMI_FIELDS}"), "--format=csv,noheader,nounits", "-lms", &ms.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().ok()?;
        let job = crate::job::JobObject::new().ok();
        #[cfg(windows)]
        if let Some(j) = &job {
            use std::os::windows::io::AsRawHandle;
            let _ = j.assign(child.as_raw_handle());
        }
        let stdout = child.stdout.take()?;
        let shared = Arc::new(Mutex::new(SmiShared { latest: BTreeMap::new(), updated: None }));
        let sh = shared.clone();
        std::thread::Builder::new()
            .name("plinth-smi-reader".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if let Some(g) = parse_smi_line(&line) {
                        let mut s = sh.lock().unwrap();
                        s.latest.insert(g.index, g);
                        s.updated = Some(Instant::now());
                    }
                }
            })
            .ok()?;
        // the first line must arrive, otherwise this is not a working nvidia-smi
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(4) {
            if shared.lock().unwrap().updated.is_some() {
                return Some(Self { child, _job: job, shared, interval });
            }
            if matches!(child.try_wait(), Ok(Some(_))) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        None
    }
}

impl GpuSource for SmiSource {
    fn name(&self) -> &'static str {
        "nvidia-smi"
    }

    fn sample(&mut self) -> Vec<GpuSample> {
        let s = self.shared.lock().unwrap();
        // data older than a few intervals is stale: report nothing rather than a frozen number
        match s.updated {
            Some(t) if t.elapsed() < self.interval * 5 + Duration::from_secs(2) => s.latest.values().cloned().collect(),
            _ => Vec::new(),
        }
    }

    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for SmiSource {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---------------------------------------------------------------------------------------------
// Windows performance counters

/// Keys an adapter by the `luid_0x........_0x........` part of a counter instance name.
pub fn luid_of(instance: &str) -> Option<String> {
    let i = instance.find("luid_0x")?;
    let rest = &instance[i..];
    // luid_0xAAAAAAAA_0xBBBBBBBB
    let end = rest.match_indices('_').nth(2).map_or(rest.len(), |(p, _)| p);
    Some(rest[..end].to_string())
}

/// The engine type of a `GPU Engine` instance (`3D`, `Compute_0`, `Copy`, ...).
pub fn engtype_of(instance: &str) -> &str {
    instance.split("engtype_").nth(1).unwrap_or("")
}

/// Adapter utilisation the way Task Manager derives it: per engine type the sum over all processes,
/// then the busiest engine type, capped at 100.
pub fn adapter_util(engines: &[(String, f64)]) -> BTreeMap<String, f64> {
    let mut per: BTreeMap<(String, String), f64> = BTreeMap::new();
    for (inst, v) in engines {
        if let Some(l) = luid_of(inst) {
            *per.entry((l, engtype_of(inst).to_string())).or_default() += v;
        }
    }
    let mut out: BTreeMap<String, f64> = BTreeMap::new();
    for ((l, _), v) in per {
        let e = out.entry(l).or_default();
        *e = e.max(v);
    }
    out.values_mut().for_each(|v| *v = v.min(100.0));
    out
}

#[cfg(windows)]
pub struct PdhSource {
    query: windows_sys::Win32::System::Performance::PDH_HQUERY,
    mem: windows_sys::Win32::System::Performance::PDH_HCOUNTER,
    eng: windows_sys::Win32::System::Performance::PDH_HCOUNTER,
    /// (name, total MiB) when the hardware probe found exactly one non-NVIDIA adapter.
    single: Option<(String, Option<u64>)>,
    primed: bool,
}

// SAFETY: PDH handles are plain integers and the source is only used from the sampler thread.
#[cfg(windows)]
unsafe impl Send for PdhSource {}

#[cfg(windows)]
impl PdhSource {
    pub fn open() -> Option<Self> {
        use windows_sys::Win32::System::Performance::*;
        let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
        // SAFETY: plain FFI with valid pointers; handles are closed in Drop.
        unsafe {
            let mut q: PDH_HQUERY = std::ptr::null_mut();
            if PdhOpenQueryW(std::ptr::null(), 0, &mut q) != 0 {
                return None;
            }
            let (mut mem, mut eng): (PDH_HCOUNTER, PDH_HCOUNTER) = (std::ptr::null_mut(), std::ptr::null_mut());
            let ok = PdhAddEnglishCounterW(q, wide("\\GPU Adapter Memory(*)\\Dedicated Usage").as_ptr(), 0, &mut mem) == 0
                && PdhAddEnglishCounterW(q, wide("\\GPU Engine(*)\\Utilization Percentage").as_ptr(), 0, &mut eng) == 0;
            if !ok {
                PdhCloseQuery(q);
                return None;
            }
            PdhCollectQueryData(q);
            let hw = plinth_runtime::HardwareProfile::probe();
            let others: Vec<_> = hw.gpus.iter().filter(|g| g.vendor != plinth_runtime::hardware::GpuVendor::Nvidia).collect();
            let single = (others.len() == 1).then(|| (others[0].name.clone(), others[0].vram_total_mib));
            Some(Self { query: q, mem, eng, single, primed: false })
        }
    }

    /// All instances of a wildcard counter as (instance name, value).
    fn read(counter: windows_sys::Win32::System::Performance::PDH_HCOUNTER) -> Vec<(String, f64)> {
        use windows_sys::Win32::System::Performance::*;
        // SAFETY: the buffer is sized by the first call and 8-byte aligned (Vec<u64>); item names point into it.
        unsafe {
            let (mut size, mut count) = (0u32, 0u32);
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut()) != PDH_MORE_DATA {
                return Vec::new();
            }
            let mut buf = vec![0u64; (size as usize).div_ceil(8) + 1];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, items) != 0 {
                return Vec::new();
            }
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let it = &*items.add(i);
                if it.FmtValue.CStatus != 0 || it.szName.is_null() {
                    continue;
                }
                let mut n = 0;
                while *it.szName.add(n) != 0 {
                    n += 1;
                }
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(it.szName, n));
                out.push((name, it.FmtValue.Anonymous.doubleValue));
            }
            out
        }
    }
}

#[cfg(windows)]
impl GpuSource for PdhSource {
    fn name(&self) -> &'static str {
        "pdh"
    }

    fn sample(&mut self) -> Vec<GpuSample> {
        use windows_sys::Win32::System::Performance::PdhCollectQueryData;
        // SAFETY: valid query handle.
        unsafe {
            PdhCollectQueryData(self.query);
        }
        // the first collection only primes the rate counters
        if !self.primed {
            self.primed = true;
            return Vec::new();
        }
        let mem = Self::read(self.mem);
        let util = adapter_util(&Self::read(self.eng));
        let mut used: BTreeMap<String, f64> = BTreeMap::new();
        for (inst, v) in &mem {
            if let Some(l) = luid_of(inst) {
                *used.entry(l).or_default() += v;
            }
        }
        for l in util.keys() {
            used.entry(l.clone()).or_default();
        }
        let single = used.len() == 1;
        used.into_iter()
            .enumerate()
            .map(|(i, (luid, bytes))| {
                let known = if single { self.single.clone() } else { None };
                GpuSample {
                    index: i as u32,
                    name: known.as_ref().map_or_else(|| format!("GPU {i} ({luid})"), |k| k.0.clone()),
                    source: "pdh".into(),
                    vram_used_mib: Some((bytes / (1024.0 * 1024.0)) as u64),
                    vram_total_mib: known.and_then(|k| k.1),
                    gpu_util_percent: util.get(&luid).map(|v| *v as f32),
                    mem_util_percent: None,
                    temperature_c: None,
                    power_w: None,
                }
            })
            .collect()
    }
}

#[cfg(windows)]
impl Drop for PdhSource {
    fn drop(&mut self) {
        // SAFETY: closing our own query handle (it also frees the counters).
        unsafe {
            windows_sys::Win32::System::Performance::PdhCloseQuery(self.query);
        }
    }
}

#[cfg(not(windows))]
pub struct PdhSource;
#[cfg(not(windows))]
impl PdhSource {
    pub fn open() -> Option<Self> {
        None
    }
}
#[cfg(not(windows))]
impl GpuSource for PdhSource {
    fn name(&self) -> &'static str {
        "pdh"
    }
    fn sample(&mut self) -> Vec<GpuSample> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smi_line_parses_numbers_and_unavailable_fields() {
        let g = parse_smi_line("0, NVIDIA GeForce RTX 5070 Ti, 3086, 16303, 18, 8, 39.90, 77.68").unwrap();
        assert_eq!((g.index, g.name.as_str(), g.vram_used_mib, g.vram_total_mib), (0, "NVIDIA GeForce RTX 5070 Ti", Some(3086), Some(16303)));
        assert_eq!((g.gpu_util_percent, g.mem_util_percent, g.temperature_c, g.power_w), (Some(18.0), Some(8.0), Some(39.9), Some(77.68)));
        let g = parse_smi_line("1, Tesla T4, 10, 15360, [N/A], [Not Supported], 50, [N/A]").unwrap();
        assert_eq!((g.gpu_util_percent, g.mem_util_percent, g.power_w), (None, None, None));
        assert_eq!(g.vram_total_mib, Some(15360));
        assert!(parse_smi_line("garbage").is_none());
        assert!(parse_smi_line("x, name, 1, 2, 3, 4, 5, 6").is_none());
    }

    #[test]
    fn counter_instances_are_grouped_per_adapter_like_task_manager() {
        let a = "pid_100_luid_0x00000000_0x0000B5E1_phys_0_eng_0_engtype_3D";
        let b = "pid_200_luid_0x00000000_0x0000B5E1_phys_0_eng_0_engtype_3D";
        let c = "pid_100_luid_0x00000000_0x0000B5E1_phys_0_eng_3_engtype_Compute_0";
        let d = "pid_100_luid_0x00000000_0x00001234_phys_0_eng_0_engtype_3D";
        assert_eq!(luid_of(a).as_deref(), Some("luid_0x00000000_0x0000B5E1"));
        assert_eq!(luid_of("luid_0x00000000_0x0000B5E1_phys_0").as_deref(), Some("luid_0x00000000_0x0000B5E1"));
        assert_eq!(engtype_of(c), "Compute_0");
        let u = adapter_util(&[(a.into(), 30.0), (b.into(), 25.0), (c.into(), 40.0), (d.into(), 150.0)]);
        assert_eq!(u["luid_0x00000000_0x0000B5E1"], 55.0, "3D engines add up across processes, the busiest type wins");
        assert_eq!(u["luid_0x00000000_0x00001234"], 100.0, "capped at 100");
    }
}
