//! Native Windows sources: registry, `GetLogicalProcessorInformationEx`, `CM_Get_Device_ID`, storage IOCTLs.
//! All of them are millisecond calls; none needs administrator rights.

use std::ffi::c_void;

use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

use super::parse::{is_integrated, is_virtual_display, vendor_of};
use super::{CpuInfo, GpuInfo, GpuSource, MediaType, OsInfo};

pub fn cpu() -> Option<CpuInfo> {
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", KEY_READ)
        .ok()?;
    let name: String = key.get_value("ProcessorNameString").ok()?;
    let mhz: Option<u32> = key.get_value("~MHz").ok();
    let logical = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);
    Some(CpuInfo {
        name: name.split_whitespace().collect::<Vec<_>>().join(" "),
        physical_cores: physical_cores(),
        logical_cores: logical,
        max_mhz: mhz,
    })
}

/// Number of `RelationProcessorCore` records.
fn physical_cores() -> Option<u32> {
    use windows_sys::Win32::System::SystemInformation::{GetLogicalProcessorInformationEx, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX};
    const RELATION_PROCESSOR_CORE: i32 = 0;
    let mut len = 0u32;
    // SAFETY: the first call only asks for the required size.
    unsafe { GetLogicalProcessorInformationEx(RELATION_PROCESSOR_CORE, std::ptr::null_mut(), &mut len) };
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    // SAFETY: `buf` has `len` bytes, as the API requested.
    let ok = unsafe { GetLogicalProcessorInformationEx(RELATION_PROCESSOR_CORE, buf.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, &mut len) };
    if ok == 0 {
        return None;
    }
    let (mut off, mut n) = (0usize, 0u32);
    while off + 8 <= len as usize {
        let rel = u32::from_le_bytes(buf[off..off + 4].try_into().ok()?);
        let size = u32::from_le_bytes(buf[off + 4..off + 8].try_into().ok()?) as usize;
        if size == 0 {
            break;
        }
        if rel == RELATION_PROCESSOR_CORE as u32 {
            n += 1;
        }
        off += size;
    }
    (n > 0).then_some(n)
}

pub fn os() -> Option<OsInfo> {
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", KEY_READ)
        .ok()?;
    let build: Option<u32> = key.get_value::<String, _>("CurrentBuildNumber").ok().and_then(|s| s.trim().parse().ok());
    let product: String = key.get_value("ProductName").ok()?;
    // ProductName still says "Windows 10" on Windows 11; the build number is the truth.
    let name = match build {
        Some(b) if b >= 22000 => product.replace("Windows 10", "Windows 11"),
        _ => product,
    };
    let major: Option<u32> = key.get_value("CurrentMajorVersionNumber").ok();
    let minor: Option<u32> = key.get_value("CurrentMinorVersionNumber").ok();
    let ubr: Option<u32> = key.get_value("UBR").ok();
    let version = match (major, minor, build) {
        (Some(a), Some(b), Some(c)) => Some(match ubr {
            Some(u) => format!("{a}.{b}.{c}.{u}"),
            None => format!("{a}.{b}.{c}"),
        }),
        _ => None,
    };
    Some(OsInfo { name, version, build, arch: std::env::consts::ARCH.to_string() })
}

/// Driver facts for present and started display devices, including the 64-bit VRAM size when reported.
pub fn display_adapters() -> Vec<GpuInfo> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{self as setup, SP_DEVINFO_DATA};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;

    // SAFETY: the class GUID is valid and the optional enumerator and parent window are absent.
    let devices = unsafe { setup::SetupDiGetClassDevsW(&setup::GUID_DEVCLASS_DISPLAY, std::ptr::null(), std::ptr::null_mut(), setup::DIGCF_PRESENT) };
    if devices == INVALID_HANDLE_VALUE as isize {
        return vec![];
    }
    let mut out: Vec<GpuInfo> = Vec::new();
    for index in 0.. {
        let mut device = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        // SAFETY: `devices` is a live set and `device` is sized for SetupAPI.
        if unsafe { setup::SetupDiEnumDeviceInfo(devices, index, &mut device) } == 0 {
            break;
        }
        let (mut status, mut problem) = (0, 0);
        // SAFETY: `DevInst` comes from this enumeration and both output pointers are valid.
        if unsafe { setup::CM_Get_DevNode_Status(&mut status, &mut problem, device.DevInst, 0) } != setup::CR_SUCCESS || status & setup::DN_STARTED == 0 {
            continue;
        }
        // SAFETY: `device` belongs to `devices`. RegKey owns and closes the returned driver key.
        let handle = unsafe { setup::SetupDiOpenDevRegKey(devices, &device, setup::DICS_FLAG_GLOBAL, 0, setup::DIREG_DRV, KEY_READ) };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            continue;
        }
        let k = RegKey::predef(handle);
        let Ok(name) = k.get_value::<String, _>("DriverDesc") else { continue };
        // The fallback driver of a card whose own driver is missing: it has no name of its own and no memory of its own,
        // so there is nothing to report; this is the one adapter left out of the list. Virtual display adapters are
        // kept, and marked, because the settings page and the diagnostics still have to show what is installed.
        if name.to_lowercase().contains("microsoft basic") {
            continue;
        }
        let provider: Option<String> = k.get_value("ProviderName").ok();
        let device_id = device_instance_id(device.DevInst);
        let virtual_display = is_virtual_display(&name, provider.as_deref(), device_id.as_deref());
        let vendor = vendor_of(&name, provider.as_deref());
        out.push(GpuInfo {
            integrated: is_integrated(&name, vendor),
            virtual_display,
            name,
            vendor,
            vram_total_mib: vram_bytes(&k).filter(|b| *b > 0).map(|b| b / (1024 * 1024)),
            vram_free_mib: None,
            driver_version: k.get_value("DriverVersion").ok(),
            compute_capability: None,
            pci_bus_id: None,
            uuid: None,
            source: GpuSource::Registry,
        });
    }
    // SAFETY: the set came from SetupAPI and is no longer in use.
    unsafe { setup::SetupDiDestroyDeviceInfoList(devices) };
    out
}

/// The PnP device instance id of this device node: `PCI\VEN_1002&DEV_744C...` for a card on the bus,
/// `ROOT\...` or `SWD\...` for a device that only software enumerates (an indirect display driver).
fn device_instance_id(devinst: u32) -> Option<String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::CM_Get_Device_IDW;
    // MAX_DEVICE_ID_LEN is 200; this buffer is comfortably above it.
    let mut buf = [0u16; 256];
    // SAFETY: `buf` is valid for `buf.len()` UTF-16 units and `devinst` comes from this enumeration.
    let cr = unsafe { CM_Get_Device_IDW(devinst, buf.as_mut_ptr(), buf.len() as u32, 0) };
    if cr != 0 {
        // CR_SUCCESS is 0; any other code leaves the buffer unusable.
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
    (len > 0).then(|| String::from_utf16_lossy(&buf[..len]))
}

/// REG_QWORD on most drivers, REG_BINARY (little endian) on some, REG_DWORD on old ones.
fn vram_bytes(k: &RegKey) -> Option<u64> {
    use winreg::enums::RegType;
    let name = "HardwareInformation.qwMemorySize";
    let v = k.get_raw_value(name).or_else(|_| k.get_raw_value("HardwareInformation.MemorySize")).ok()?;
    match v.vtype {
        RegType::REG_QWORD | RegType::REG_BINARY if v.bytes.len() >= 8 => Some(u64::from_le_bytes(v.bytes[..8].try_into().ok()?)),
        RegType::REG_DWORD | RegType::REG_BINARY if v.bytes.len() >= 4 => Some(u32::from_le_bytes(v.bytes[..4].try_into().ok()?) as u64),
        _ => None,
    }
}

// ------------------------------------------------------------------------------- storage IOCTLs

const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;
const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
const STORAGE_DEVICE_PROPERTY: u32 = 0;
const STORAGE_DEVICE_SEEK_PENALTY_PROPERTY: u32 = 7;
const BUS_TYPE_NVME: u32 = 17;

struct VolumeHandle(windows_sys::Win32::Foundation::HANDLE);

impl VolumeHandle {
    /// Opens `\\.\X:` with no access rights, which is enough for these queries.
    fn open(letter: char) -> Option<VolumeHandle> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
        let path: Vec<u16> = format!(r"\\.\{}:", letter.to_ascii_uppercase()).encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: valid NUL-terminated path, no security attributes, no template.
        let h = unsafe {
            CreateFileW(path.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut())
        };
        (h != INVALID_HANDLE_VALUE).then_some(VolumeHandle(h))
    }

    fn ioctl(&self, code: u32, input: &[u8], output: &mut [u8]) -> Option<usize> {
        use windows_sys::Win32::System::IO::DeviceIoControl;
        let mut returned = 0u32;
        // SAFETY: buffers are valid for their stated lengths for the duration of the call.
        let ok = unsafe {
            DeviceIoControl(
                self.0,
                code,
                if input.is_empty() { std::ptr::null() } else { input.as_ptr() as *const c_void },
                input.len() as u32,
                output.as_mut_ptr() as *mut c_void,
                output.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(returned as usize)
    }
}

impl Drop for VolumeHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateFileW and is closed once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// Physical disk number behind a drive letter (matches `Get-PhysicalDisk` `DeviceId`).
pub fn disk_number(letter: char) -> Option<u32> {
    let h = VolumeHandle::open(letter)?;
    let mut out = [0u8; 12]; // STORAGE_DEVICE_NUMBER { DeviceType, DeviceNumber, PartitionNumber }
    let n = h.ioctl(IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut out)?;
    (n >= 12).then(|| u32::from_le_bytes(out[4..8].try_into().unwrap()))
}

fn query_property(h: &VolumeHandle, property_id: u32, out: &mut [u8]) -> Option<usize> {
    // STORAGE_PROPERTY_QUERY { PropertyId, QueryType = PropertyStandardQuery (0), AdditionalParameters[1] }
    let mut q = [0u8; 12];
    q[..4].copy_from_slice(&property_id.to_le_bytes());
    h.ioctl(IOCTL_STORAGE_QUERY_PROPERTY, &q, out)
}

/// Media type and model straight from the storage stack: NVMe by bus type, SSD/HDD by the
/// seek-penalty flag. Used when `Get-PhysicalDisk` is unavailable.
pub fn media_of_volume(letter: char) -> Option<(MediaType, Option<String>)> {
    let h = VolumeHandle::open(letter)?;
    let mut dev = [0u8; 1024];
    let n = query_property(&h, STORAGE_DEVICE_PROPERTY, &mut dev)?;
    let bus = (n >= 32).then(|| u32::from_le_bytes(dev[28..32].try_into().unwrap()));
    let product_off = u32::from_le_bytes(dev[16..20].try_into().unwrap()) as usize;
    let model = (product_off > 0 && product_off < n).then(|| {
        let end = dev[product_off..n].iter().position(|&b| b == 0).map(|p| product_off + p).unwrap_or(n);
        String::from_utf8_lossy(&dev[product_off..end]).trim().to_string()
    });
    if bus == Some(BUS_TYPE_NVME) {
        return Some((MediaType::Nvme, model));
    }
    let mut sp = [0u8; 16]; // DEVICE_SEEK_PENALTY_DESCRIPTOR { Version, Size, IncursSeekPenalty }
    let m = query_property(&h, STORAGE_DEVICE_SEEK_PENALTY_PROPERTY, &mut sp)?;
    let media = if m >= 9 {
        if sp[8] != 0 { MediaType::Hdd } else { MediaType::Ssd }
    } else {
        MediaType::Unknown
    };
    Some((media, model))
}
