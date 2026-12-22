//! The hardware profile in the shape the UI reads, and the two small hardware structs the other crates take.

use super::state::gib;
use plinth_engines::{GpuFacts, GpuVendor as EGpuVendor, HardwareFacts};
use plinth_hub::Hardware;
use plinth_runtime::{
    hardware::{select_primary_gpu, GpuInfo, GpuVendor},
    HardwareProfile,
};
use serde_json::{json, Value};

fn cc(s: &Option<String>) -> Option<(u32, u32)> {
    let (a, b) = s.as_deref()?.split_once('.')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

fn r1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// The adapters in the order the UI reads them: the primary card first ([`select_primary_gpu`]), then the rest as the
/// probe listed them. The UI shows `gpus[0]` wherever it means "this PC's card", so the virtual display adapter some
/// remote-desktop software installs must not be first (issue #60); it stays in the list, marked, for the hardware card.
fn ordered_gpus(p: &HardwareProfile) -> Vec<&GpuInfo> {
    let primary = select_primary_gpu(&p.gpus);
    let mut out: Vec<&GpuInfo> = Vec::with_capacity(p.gpus.len());
    if let Some(primary) = primary {
        out.push(primary);
    }
    out.extend(p.gpus.iter().filter(|g| !primary.is_some_and(|primary| std::ptr::eq(*g, primary))));
    out
}

pub fn profile_json(p: &HardwareProfile) -> Value {
    let cpu = p.cpu.as_ref();
    let mem = p.memory.as_ref();
    // The number each adapter has in the facts an engine launch is given ([`engine_facts`]): a virtual display adapter is not in
    // that list and the order is the probe's, which is not this list's order (the primary card comes first here). The Parameters
    // screen names a card by this number, so it is the same number the plan, `--devices` and the engine's own `--device` use.
    let facts: Vec<&GpuInfo> = p.gpus.iter().filter(|g| !g.virtual_display).collect();
    json!({
        "source": "real",
        "probe_ms": p.probe_ms,
        "cpu": { "name": cpu.map(|c| c.name.clone()).unwrap_or_default(), "cores": cpu.and_then(|c| c.physical_cores).unwrap_or(0), "threads": cpu.map(|c| c.logical_cores).unwrap_or(0) },
        "ram": { "total_gb": mem.map(|m| r1(gib(m.total_bytes))).unwrap_or(0.0), "free_gb": mem.map(|m| r1(gib(m.free_bytes))).unwrap_or(0.0) },
        "gpus": ordered_gpus(p).into_iter().map(|g| json!({
            "name": g.name,
            "vendor": match g.vendor { GpuVendor::Nvidia => "nvidia", GpuVendor::Amd => "amd", GpuVendor::Intel => "intel", GpuVendor::Other => "other" },
            "integrated": g.integrated,
            "virtual_display": g.virtual_display,
            "vram_gb": g.vram_total_mib.map(|m| (m as f64 / 1024.0 * 10.0).round() / 10.0).unwrap_or(0.0),
            "vram_free_gb": g.vram_free_mib.map(|m| r1(m as f64 / 1024.0)),
            "driver": g.driver_version,
            "cuda_cc": g.compute_capability,
            // absent for a virtual display adapter, which no engine can run on
            "engine_index": facts.iter().position(|f| std::ptr::eq(*f, g)),
        })).collect::<Vec<_>>(),
        "volumes": p.volumes.iter().filter(|v| v.fixed).map(|v| {
            // The folder Plinth proposes on this disk: `D:\Plinth` on Windows, `~/Plinth` under the
            // filesystem root on Unix, where `/Plinth` belongs to root (#289). The prepare page's location
            // list reads this instead of gluing the name onto the mount itself.
            let library = plinth_runtime::Library::library_dir_on(&v.mount);
            // The free space the location list shows beside that folder is the folder's own, read where
            // the folder actually is — the volume's figure is the answer for the disk, and for a home
            // folder on another volume it was the root disk's number while the plan for the same folder
            // used the folder's own (#289). `null` is unknown, never another volume's number. On Windows
            // `free_bytes_for` keeps the cached drive figure as the fallback.
            let library_free = library.as_deref().and_then(|l| free_bytes_for(p, l));
            json!({
                "mount": v.mount,
                "label": match &v.label { Some(l) if !l.is_empty() => json!(format!("{l} ({})", v.mount.trim_end_matches('\\'))), _ => Value::Null },
                "drive": v.mount.trim_end_matches('\\'),
                "library": library.map(|p| p.to_string_lossy().into_owned()),
                "library_free_gb": library_free.map(|b| b as f64 / 1e9),
                "total_gb": v.total_bytes as f64 / 1e9,
                "free_gb": v.free_bytes as f64 / 1e9,
                "media": match v.media_type { plinth_runtime::hardware::MediaType::Nvme => "nvme", plinth_runtime::hardware::MediaType::Ssd => "ssd", plinth_runtime::hardware::MediaType::Hdd => "hdd", _ => "unknown" },
                "system": v.mount.to_ascii_uppercase().starts_with(&std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()).to_ascii_uppercase()),
            })
        }).collect::<Vec<_>>(),
        "os": p.os.as_ref().map(|o| format!("{}{}", o.name, o.version.as_ref().map(|v| format!(" {v}")).unwrap_or_default())).unwrap_or_default(),
        "summary": p.summary,
        "notes": p.notes,
    })
}

/// What the hub's estimator needs: the best discrete GPU and installed RAM.
pub fn hub_hardware(p: &HardwareProfile) -> Hardware {
    let g = p.best_gpu();
    let mut h = Hardware::new(0.0, p.memory.as_ref().map(|m| gib(m.total_bytes)).unwrap_or(16.0));
    if let Some(g) = g {
        h.gpu_name = Some(g.name.clone());
        h.vram_bytes = g.vram_total_mib.unwrap_or(0) * 1024 * 1024;
        h.compute_capability = cc(&g.compute_capability);
    }
    h
}

pub fn engine_facts(p: &HardwareProfile) -> HardwareFacts {
    HardwareFacts {
        gpus: p
            .gpus
            .iter()
            // A virtual display adapter is not a device an engine can run on: it has no compute device and its
            // memory is the screen's, so it never enters the facts a launch and its estimate are read from.
            .filter(|g| !g.virtual_display)
            .map(|g| GpuFacts {
                name: g.name.clone(),
                vendor: match g.vendor {
                    GpuVendor::Nvidia => EGpuVendor::Nvidia,
                    GpuVendor::Amd => EGpuVendor::Amd,
                    GpuVendor::Intel => EGpuVendor::Intel,
                    GpuVendor::Other => EGpuVendor::Other,
                },
                vram_total_mib: g.vram_total_mib.unwrap_or(0),
                vram_free_mib: g.vram_free_mib,
                compute_capability: cc(&g.compute_capability),
                driver_version: g.driver_version.clone(),
                uuid: g.uuid.clone(),
            })
            .collect(),
        ram_total_bytes: p.memory.as_ref().map(|m| m.total_bytes).unwrap_or(0),
        ram_free_bytes: p.memory.as_ref().map(|m| m.free_bytes),
    }
}

/// Free space in bytes where the library folder actually is: the folder itself, or the nearest
/// parent that exists when it has not been made yet (the rule #268 reads a planned path with).
/// The cached profile is only the Windows fallback, so a folder that cannot be read keeps the
/// answer it had there; on Unix every absolute path starts with `/`, and answering it with the
/// root volume's free space was wrong for `/dev/shm`, a home on another mount, or a folder that
/// cannot be read (#289). `None` is "unknown": no number is made up from `/` or a zero.
pub fn free_bytes_for(p: &HardwareProfile, path: &std::path::Path) -> Option<u64> {
    let measured = plinth_runtime::library::free_bytes_at(path);
    #[cfg(windows)]
    {
        measured.or_else(|| {
            let letter = path.to_string_lossy().chars().next()?.to_ascii_uppercase();
            p.volumes.iter().find(|v| v.mount.chars().next().map(|c| c.to_ascii_uppercase()) == Some(letter)).map(|v| v.free_bytes)
        })
    }
    #[cfg(not(windows))]
    {
        let _ = p;
        measured
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plinth_runtime::hardware::{HardwareSummary, MediaType, VolumeInfo};

    fn profile_with(mount: &str, free: u64) -> HardwareProfile {
        HardwareProfile {
            cpu: None,
            memory: None,
            gpus: vec![],
            cuda_driver_version: None,
            volumes: vec![VolumeInfo {
                mount: mount.into(),
                label: None,
                filesystem: None,
                total_bytes: 1 << 40,
                free_bytes: free,
                media_type: MediaType::Unknown,
                disk_model: None,
                fixed: true,
            }],
            os: None,
            summary: HardwareSummary::default(),
            notes: vec![],
            probe_ms: 0,
        }
    }

    fn profile_with_root(free: u64) -> HardwareProfile {
        profile_with("/", free)
    }

    /// Issue #289: on Unix the profile lists the root volume as `/`, and the old lookup answered
    /// every absolute path with it. `/dev/shm` is a volume of its own: its folder must not report
    /// the number cached for `/`.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_on_dev_shm_does_not_report_the_root_volume_cached_free_space() {
        let shm = std::path::Path::new("/dev/shm");
        if !shm.is_dir() || fs4::available_space(shm).is_err() {
            return; // no separate tmpfs volume here: the nearest-parent test below still pins the rule
        }
        let p = profile_with_root(12_345);
        let got = free_bytes_for(&p, &shm.join("a-library-not-made-yet"));
        assert!(got.is_some(), "a real folder is measured, not left unknown");
        assert_ne!(got, Some(12_345), "the cached root number is not the answer for another volume");
    }

    /// Issue #289: a library folder that is not made yet is measured at the nearest folder that is
    /// (a path with spaces included), and a path that cannot hold a folder is unknown — never the
    /// root volume's number and never a made-up zero.
    #[test]
    fn a_folder_that_is_not_made_yet_is_measured_at_its_parent_and_a_file_is_unknown() {
        let d = tempfile::tempdir().unwrap();
        let spaced = d.path().join("a folder with spaces");
        std::fs::create_dir_all(&spaced).unwrap();
        let nested = spaced.join("Plinth").join("store");
        let p = profile_with_root(67_890);
        let got = free_bytes_for(&p, &nested);
        assert!(got.is_some(), "the nearest existing parent answers");
        assert_ne!(got, Some(67_890), "not the profile's cached number");
        let file = d.path().join("not a folder");
        std::fs::write(&file, b"").unwrap();
        assert_eq!(free_bytes_for(&p, &file.join("Plinth")), None, "a file cannot hold the library: unknown");
    }

    /// Windows keeps the answer it had when a folder cannot be measured: the cached drive figure is
    /// the fallback there, so this change never turns a usable number into unknown (#289).
    #[cfg(windows)]
    #[test]
    fn a_folder_that_cannot_be_measured_keeps_the_windows_profile_answer() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("a file");
        std::fs::write(&file, b"").unwrap();
        let letter = d.path().to_string_lossy().chars().next().unwrap();
        let mount = format!("{}:{}", letter, std::path::MAIN_SEPARATOR);
        let p = profile_with(&mount, 24_680);
        assert_eq!(free_bytes_for(&p, &file.join("Plinth")), Some(24_680), "the drive's answer is not degraded");
    }

    /// Issue #289: the free space the prepare page's location list shows beside the folder Plinth
    /// proposes is read at that folder (`library_free_gb`), not at the volume it happens to sit on.
    /// With the person's home on another volume, the volume's cached figure was the root disk's free
    /// space while the plan for the same folder used the folder's own. The volume's figure stays as
    /// it was, for the storage cards that describe the disk itself.
    #[test]
    fn the_proposed_library_carries_its_own_free_space_and_the_volume_keeps_the_disk_figure() {
        let d = tempfile::tempdir().unwrap();
        let mount = d.path().to_string_lossy().into_owned();
        let p = profile_with(&mount, 12_345);
        let pj = profile_json(&p);
        let v = &pj["volumes"][0];
        assert_eq!(v["library"].as_str(), Some(d.path().join("Plinth").to_string_lossy().as_ref()), "the proposal is the folder on this disk");
        let free = v["library_free_gb"].as_f64().expect("the folder's parent is readable: the list has a figure");
        assert!(free > 0.0, "measured, not a made-up zero: {free}");
        let cached = v["free_gb"].as_f64().unwrap();
        assert!((cached - 12_345.0 / 1e9).abs() < 1e-9, "the storage cards keep the volume's own figure: {cached}");
    }

    /// Issue #289: a proposed folder that cannot be read is unknown on Unix (the list says so, it does
    /// not borrow another volume's number); Windows keeps the cached drive figure it always used.
    #[test]
    fn a_proposed_library_that_cannot_be_measured_is_unknown_on_unix_and_keeps_the_windows_answer() {
        let d = tempfile::tempdir().unwrap();
        let mount = d.path().to_string_lossy().into_owned();
        // A file where the library would go: the path cannot hold a folder, so the folder's volume is
        // not the answer.
        std::fs::write(d.path().join("Plinth"), b"a file, not a library").unwrap();
        let p = profile_with(&mount, 24_680);
        let pj = profile_json(&p);
        let got = pj["volumes"][0]["library_free_gb"].as_f64();
        #[cfg(unix)]
        assert_eq!(got, None, "unknown, never another volume's number or a zero");
        #[cfg(windows)]
        assert!((got.expect("the cached drive figure stays") - 24_680.0 / 1e9).abs() < 1e-9, "the Windows answer is not degraded");
    }
}
