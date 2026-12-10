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
        "volumes": p.volumes.iter().filter(|v| v.fixed).map(|v| json!({
            "mount": v.mount,
            "label": match &v.label { Some(l) if !l.is_empty() => json!(format!("{l} ({})", v.mount.trim_end_matches('\\'))), _ => Value::Null },
            "drive": v.mount.trim_end_matches('\\'),
            "total_gb": v.total_bytes as f64 / 1e9,
            "free_gb": v.free_bytes as f64 / 1e9,
            "media": match v.media_type { plinth_runtime::hardware::MediaType::Nvme => "nvme", plinth_runtime::hardware::MediaType::Ssd => "ssd", plinth_runtime::hardware::MediaType::Hdd => "hdd", _ => "unknown" },
            "system": v.mount.to_ascii_uppercase().starts_with(&std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()).to_ascii_uppercase()),
        })).collect::<Vec<_>>(),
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
            })
            .collect(),
        ram_total_bytes: p.memory.as_ref().map(|m| m.total_bytes).unwrap_or(0),
        ram_free_bytes: p.memory.as_ref().map(|m| m.free_bytes),
    }
}

/// Free space in bytes of the volume that holds `path`, from the cached profile.
pub fn free_bytes_for(p: &HardwareProfile, path: &std::path::Path) -> Option<u64> {
    let letter = path.to_string_lossy().chars().next()?.to_ascii_uppercase();
    p.volumes.iter().find(|v| v.mount.chars().next().map(|c| c.to_ascii_uppercase()) == Some(letter)).map(|v| v.free_bytes)
}
