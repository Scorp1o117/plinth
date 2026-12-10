//! Scripts for the external sources and pure parsers for their output (unit-tested on fixtures).
//!
//! The scripts use single quotes only, so they can be passed through `powershell.exe -Command`
//! as one argument without quoting problems.

use std::collections::HashMap;

use serde_json::Value;

use super::{normalize_pci_bus_id, GpuInfo, GpuSource, GpuVendor, MediaType, OsInfo};

/// Physical disks. Joined to volumes in Rust through the disk number of each volume
/// (`DeviceId` of `Get-PhysicalDisk` equals the disk number on a plain, non-Storage-Spaces setup).
pub const STORAGE_SCRIPT: &str = "$ErrorActionPreference='SilentlyContinue'; \
[Console]::OutputEncoding=[Text.Encoding]::UTF8; \
$pd=@(Get-PhysicalDisk | ForEach-Object { [pscustomobject]@{id=[string]$_.DeviceId; model=$_.FriendlyName; \
media=[string]$_.MediaType; bus=[string]$_.BusType; spindle=[int64]$_.SpindleSpeed} }); \
ConvertTo-Json -Compress -Depth 4 ([pscustomobject]@{pd=$pd})";
#[derive(Debug, Clone, PartialEq)]
pub struct DiskInfo {
    pub media_type: MediaType,
    pub model: Option<String>,
}

fn s(v: &Value, key: &str) -> Option<String> {
    let t = v.get(key)?.as_str()?.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// PowerShell collapses one-element arrays in some versions; accept an object or an array.
fn items(v: Option<&Value>) -> Vec<&Value> {
    match v {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(o @ Value::Object(_)) => vec![o],
        _ => vec![],
    }
}
pub fn vendor_of(name: &str, compat: Option<&str>) -> GpuVendor {
    let hay = format!("{} {}", name, compat.unwrap_or("")).to_lowercase();
    if hay.contains("nvidia") || hay.contains("geforce") || hay.contains("quadro") {
        GpuVendor::Nvidia
    } else if hay.contains("amd") || hay.contains("radeon") || hay.contains("advanced micro") {
        GpuVendor::Amd
    } else if hay.contains("intel") {
        GpuVendor::Intel
    } else {
        GpuVendor::Other
    }
}

pub fn is_integrated(name: &str, vendor: GpuVendor) -> bool {
    let l = name.to_lowercase();
    match vendor {
        GpuVendor::Intel => !l.contains("arc"),
        GpuVendor::Amd => {
            l.contains("radeon graphics")
                || l.contains("radeon(tm) graphics")
                || l.contains("vega") && l.contains("graphics")
                || ends_with_digits_m(&l)
        }
        _ => false,
    }
}

/// Products and drivers that are not a graphics card: remote-desktop and screen-casting adapters that add a monitor of
/// their own. Compared case-insensitively against the driver name, the provider and the PnP device id, so one list
/// covers the vendor's own name ("ToDesk Virtual Display Adapter"), a bare product name ("spacedesk") and a driver name
/// ("IddSampleDriver"). A word is never enough on its own: issue #60 is a Radeon RX 7900 XT machine whose memory was
/// read off a virtual monitor, so the list errs on the side of naming a display device virtual.
const VIRTUAL_DISPLAY_MARKERS: &[&str] = &[
    "parsec",
    "todesk",
    "sunlogin",
    // 向日葵, Oray's screen sharing product
    "向日葵",
    "oray",
    "rustdesk",
    "spacedesk",
    "duet display",
    "duet",
    "displaylink",
    "iddsampledriver",
    "indirect display",
    "meta virtual monitor",
    "splashtop",
    "usb mobile monitor",
    "virtual display",
    "mirror driver",
    "vdd",
    "virtual",
    "remote display",
];

/// Is this display adapter a screen that exists only in software?
///
/// Two independent signals, either one enough:
///
/// * the device is enumerated by software, not on a bus. A real card is a `PCI\` (or `USB\`) device; an indirect
///   display driver installs under `ROOT\` or `SWD\` and its device id or service name carries `UMDF`/`IDD`.
/// * the driver or provider names a known virtual display product or driver (see [`VIRTUAL_DISPLAY_MARKERS`]).
///
/// `name` is the driver key's `DriverDesc`, `provider` its `ProviderName`, `device_id` the PnP device instance id
/// (`PCI\VEN_1002&DEV_744C...`, `ROOT\DISPLAY\0000`, `SWD\IddSampleDriver\0001`). A caller without a device id passes
/// `None`; the name then has to answer on its own.
pub fn is_virtual_display(name: &str, provider: Option<&str>, device_id: Option<&str>) -> bool {
    let id = device_id.unwrap_or("").trim().to_lowercase();
    // `idd` appears in no PCI id: those are hexadecimal VEN_/DEV_/SUBSYS_ numbers, and a real card never carries it.
    if id.starts_with("root\\") || id.starts_with("swd\\") || id.contains("umdf") || id.contains("idd") {
        return true;
    }
    let hay = format!("{} {} {}", name, provider.unwrap_or(""), id).to_lowercase();
    VIRTUAL_DISPLAY_MARKERS.iter().any(|marker| hay.contains(marker))
}

/// `Radeon 780M`, `Radeon 890M`: integrated parts carry an `M` suffix.
fn ends_with_digits_m(l: &str) -> bool {
    let t = l.trim();
    t.ends_with('m') && t.chars().rev().nth(1).is_some_and(|c| c.is_ascii_digit()) && t.contains("radeon")
}

/// `name, memory.total, memory.free, driver_version[, compute_cap], uuid, pci.bus_id` with
/// `noheader,nounits`. `with_compute_cap` says whether the query asked for that field; `uuid` and
/// `pci.bus_id` are always asked for, because they are what tells two sources' entries for one card apart.
pub fn parse_nvidia_smi_csv(text: &str, with_compute_cap: bool) -> Result<Vec<GpuInfo>, String> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        // The name may contain a comma; the fixed fields are counted from the right.
        let tail = if with_compute_cap { 6 } else { 5 };
        if fields.len() < tail + 1 {
            return Err(format!("unexpected line {line:?}"));
        }
        let name_end = fields.len() - tail;
        let name = fields[..name_end].join(", ");
        let tailf = &fields[name_end..];
        let num = |t: &str| t.parse::<u64>().ok();
        let opt = |t: &str| (!t.is_empty() && !t.starts_with('[') && !t.eq_ignore_ascii_case("n/a")).then(|| t.to_string());
        let (cc, uuid, bus) = if with_compute_cap {
            (opt(tailf[3]), opt(tailf[4]), opt(tailf[5]))
        } else {
            (None, opt(tailf[3]), opt(tailf[4]))
        };
        out.push(GpuInfo {
            vendor: GpuVendor::Nvidia,
            integrated: false,
            // `nvidia-smi` lists the driver's own cards, never a screen that exists only in software.
            virtual_display: false,
            name,
            vram_total_mib: num(tailf[0]),
            vram_free_mib: num(tailf[1]),
            driver_version: opt(tailf[2]),
            compute_capability: cc,
            pci_bus_id: bus.as_deref().and_then(normalize_pci_bus_id),
            uuid,
            source: GpuSource::NvidiaSmi,
        });
    }
    Ok(out)
}

/// "CUDA Version: 13.1" (older drivers) or "CUDA UMD Version: 13.5" (newer) in the header of
/// plain `nvidia-smi`.
pub fn parse_cuda_version(text: &str) -> Option<String> {
    let rest = text.split("CUDA Version:").nth(1).or_else(|| text.split("CUDA UMD Version:").nth(1))?;
    let v: String = rest.trim_start().chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    (!v.is_empty()).then_some(v)
}

/// disk number -> physical disk
pub fn parse_storage(json: &str) -> Result<HashMap<u32, DiskInfo>, String> {
    let root: Value = serde_json::from_str(json.trim().trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let mut disks = HashMap::new();
    for d in items(root.get("pd")) {
        let Some(id) = s(d, "id").and_then(|i| i.parse::<u32>().ok()) else { continue };
        disks.insert(
            id,
            DiskInfo {
                media_type: classify_media(
                    s(d, "bus").as_deref().unwrap_or(""),
                    s(d, "media").as_deref().unwrap_or(""),
                    d.get("spindle").and_then(Value::as_i64),
                ),
                model: s(d, "model"),
            },
        );
    }
    Ok(disks)
}
pub fn classify_media(bus: &str, media: &str, spindle: Option<i64>) -> MediaType {
    if bus.eq_ignore_ascii_case("nvme") {
        return MediaType::Nvme;
    }
    match media.to_ascii_uppercase().as_str() {
        "SSD" => MediaType::Ssd,
        "HDD" => MediaType::Hdd,
        _ => match spindle {
            Some(0) => MediaType::Ssd,
            Some(rpm) if rpm > 0 && rpm != 0xFFFF_FFFF => MediaType::Hdd,
            _ => MediaType::Unknown,
        },
    }
}

/// `Microsoft Windows [Version 10.0.26100.4061]`, also localised ("[版本 10.0.26200.1]").
pub fn parse_ver(text: &str) -> Option<OsInfo> {
    let inner = text.split('[').nth(1)?.split(']').next()?;
    let version: String = inner
        .split_whitespace()
        .find(|t| t.chars().next().is_some_and(|c| c.is_ascii_digit()) && t.contains('.'))?
        .to_string();
    let build = version.split('.').nth(2).and_then(|b| b.parse().ok());
    let name = if build.is_some_and(|b: u32| b >= 22000) { "Windows 11" } else { "Windows" };
    Some(OsInfo {
        name: name.into(),
        version: Some(version),
        build,
        arch: std::env::consts::ARCH.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_smi_with_compute_cap_uuid_and_bus_id() {
        let g = parse_nvidia_smi_csv("NVIDIA GeForce RTX 5070 Ti, 16303, 13714, 621.40, 12.0, GPU-cc020599-45f5, 00000000:01:00.0\r\n", true).unwrap();
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].name, "NVIDIA GeForce RTX 5070 Ti");
        assert_eq!(g[0].vram_total_mib, Some(16303));
        assert_eq!(g[0].vram_free_mib, Some(13714));
        assert_eq!(g[0].driver_version.as_deref(), Some("621.40"));
        assert_eq!(g[0].compute_capability.as_deref(), Some("12.0"));
        assert_eq!(g[0].uuid.as_deref(), Some("GPU-cc020599-45f5"));
        assert_eq!(g[0].pci_bus_id.as_deref(), Some("0000:01:00.0"));
    }

    #[test]
    fn nvidia_smi_without_compute_cap_and_na_values() {
        let g = parse_nvidia_smi_csv("Tesla T4, 15360, [N/A], 535.54, GPU-t4, 00000000:3B:00.0\nQuadro, K, 4096, 100, 391.01, [N/A], [N/A]\n", false).unwrap();
        assert_eq!(g[0].compute_capability, None);
        assert_eq!(g[0].vram_free_mib, None);
        assert_eq!(g[0].driver_version.as_deref(), Some("535.54"));
        assert_eq!(g[0].uuid.as_deref(), Some("GPU-t4"));
        assert_eq!(g[0].pci_bus_id.as_deref(), Some("0000:3b:00.0"));
        assert_eq!(g[1].name, "Quadro, K");
        assert_eq!(g[1].vram_total_mib, Some(4096));
        assert_eq!(g[1].driver_version.as_deref(), Some("391.01"));
        assert!(g[1].uuid.is_none() && g[1].pci_bus_id.is_none(), "[N/A] is an absent identity, not a value");
        assert!(parse_nvidia_smi_csv("garbage", false).is_err());
        assert!(parse_nvidia_smi_csv("a, 1, 2, 3, 4", true).is_err());
    }

    #[test]
    fn cuda_version_from_header() {
        let h = "| NVIDIA-SMI 581.15   Driver Version: 581.15   CUDA Version: 13.0     |";
        assert_eq!(parse_cuda_version(h).as_deref(), Some("13.0"));
        let new = "| NVIDIA-SMI 621.40   KMD Version: 621.40   CUDA UMD Version: 13.5   |";
        assert_eq!(parse_cuda_version(new).as_deref(), Some("13.5"));
        assert_eq!(parse_cuda_version("nothing"), None);
    }

    #[test]
    fn storage_mapping_and_media_classification() {
        let json = r#"{"pd":[{"id":"0","model":"WD PC SN740","media":"SSD","bus":"NVMe","spindle":0},
                             {"id":"1","model":"Old Disk","media":"Unspecified","bus":"SATA","spindle":7200},
                             {"id":"2","model":"Sata SSD","media":"SSD","bus":"SATA","spindle":0}]}"#;
        let m = parse_storage(json).unwrap();
        assert_eq!(m[&0].media_type, MediaType::Nvme);
        assert_eq!(m[&1].media_type, MediaType::Hdd);
        assert_eq!(m[&2].media_type, MediaType::Ssd);
        assert_eq!(m[&0].model.as_deref(), Some("WD PC SN740"));
        assert!(!m.contains_key(&9));
        assert_eq!(classify_media("USB", "Unspecified", None), MediaType::Unknown);
        // PowerShell turns a one-element array into a plain object
        let one = parse_storage(r#"{"pd":{"id":"3","model":"X","media":"HDD","bus":"SATA","spindle":5400}}"#).unwrap();
        assert_eq!(one[&3].media_type, MediaType::Hdd);
        assert!(parse_storage("nope").is_err());
    }

    #[test]
    fn vendor_and_integrated_detection() {
        assert_eq!(vendor_of("AMD Radeon(TM) Graphics", Some("Advanced Micro Devices, Inc.")), GpuVendor::Amd);
        assert!(is_integrated("AMD Radeon(TM) Graphics", GpuVendor::Amd));
        assert!(is_integrated("AMD Radeon 780M", GpuVendor::Amd));
        assert!(!is_integrated("AMD Radeon RX 7900 XTX", GpuVendor::Amd));
        assert!(is_integrated("Intel(R) UHD Graphics 770", GpuVendor::Intel));
        assert!(!is_integrated("Intel(R) Arc(TM) A770", GpuVendor::Intel));
        assert_eq!(vendor_of("NVIDIA GeForce RTX 5070 Ti", None), GpuVendor::Nvidia);
    }
    #[test]
    fn a_virtual_display_product_is_recognised_by_its_name() {
        // every product and driver the issue names, one case each, in the spelling Windows uses
        let virtual_ones = [
            ("Parsec Virtual Display Adapter", None),
            ("ToDesk Virtual Display Adaptor", None),
            ("Sunlogin Virtual Display", Some("Oray")),
            ("向日葵远程控制虚拟显示器", None),
            ("RustDesk Virtual Display", None),
            ("spacedesk Display", None),
            ("Duet Display", None),
            ("DisplayLink USB Device", Some("DisplayLink Corp.")),
            ("IddSampleDriver Device", None),
            ("Indirect Display Driver", None),
            ("Meta Virtual Monitor", None),
            ("Splashtop Virtual Display", None),
            ("USB Mobile Monitor", None),
            ("Virtual Display", None),
            ("Demo Mirror Driver", None),
            ("VDD Device", None),
            ("Microsoft Remote Display Adapter", Some("Microsoft")),
        ];
        for (name, provider) in virtual_ones {
            assert!(is_virtual_display(name, provider, None), "{name:?} should be a virtual display");
        }
        // the same names on a card, in the odd capitalisation a driver key may hold
        assert!(is_virtual_display("SPACEDESK", None, None));
        assert!(is_virtual_display("todesk", None, None));
    }

    #[test]
    fn a_software_enumerated_device_is_a_virtual_display_whatever_its_name() {
        // indirect display drivers install under ROOT\ or SWD\; a real card is a PCI device
        for id in [
            r"ROOT\DISPLAY\0000",
            r"ROOT\PARSEC\0000",
            r"SWD\IddSampleDriver\0001",
            r"SWD\WudfRd\0002",
        ] {
            assert!(is_virtual_display("Display Adapter", None, Some(id)), "{id} should be a virtual display");
        }
        assert!(is_virtual_display("Display Adapter", None, Some(r"PCI\VEN_1234&DEV_5678\1&umdf")));
    }

    #[test]
    fn a_real_card_is_not_a_virtual_display() {
        let real = [
            ("AMD Radeon RX 7900 XT", Some("Advanced Micro Devices, Inc.")),
            ("NVIDIA GeForce RTX 4090", Some("NVIDIA")),
            ("Intel(R) UHD Graphics 770", Some("Intel Corporation")),
            ("AMD Radeon(TM) Graphics", Some("Advanced Micro Devices, Inc.")),
        ];
        for (name, provider) in real {
            let id = r"PCI\VEN_1002&DEV_744C&SUBSYS_79001DA2&REV_C8\6&1A2B3C4D&0&00000019";
            assert!(!is_virtual_display(name, provider, Some(id)), "{name:?} should be a real card");
            assert!(!is_virtual_display(name, provider, None), "{name:?} should be a real card");
        }
    }

    #[test]
    fn ver_output_english_and_localised() {
        let a = parse_ver("\r\nMicrosoft Windows [Version 10.0.26100.4061]\r\n").unwrap();
        assert_eq!((a.build, a.name.as_str()), (Some(26100), "Windows 11"));
        let b = parse_ver("Microsoft Windows [版本 10.0.19045.5555]").unwrap();
        assert_eq!((b.build, b.name.as_str()), (Some(19045), "Windows"));
        assert!(parse_ver("nothing").is_none());
    }
}
