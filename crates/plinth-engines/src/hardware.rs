//! The hardware facts the engine adapters need.
//!
//! `plinth-runtime` owns the real `HardwareProfile`. Until it lands, this crate takes only the
//! handful of fields it actually reads, through this small struct. Integration maps
//! `HardwareProfile` onto it (or replaces it) in one place.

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
            gpus: probe_nvidia_smi(),
            ram_total_bytes: ram::total_and_free().0,
            ram_free_bytes: Some(ram::total_and_free().1).filter(|v| *v > 0),
        }
    }
}

fn probe_nvidia_smi() -> Vec<GpuFacts> {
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

    #[cfg(not(windows))]
    pub fn total_and_free() -> (u64, u64) {
        (0, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
