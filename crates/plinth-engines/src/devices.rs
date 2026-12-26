//! Which backend devices a launch uses, so that the cards whose free video memory was read are the cards the engine runs on.
//!
//! The hardware probe lists the cards in `nvidia-smi` order (PCI bus order) and the memory figures read the set of cards
//! [`HardwareFacts::select_gpus`] names ([`Devices`]: every suitable card by default, or the person's own list). llama.cpp numbers
//! its own devices (`CUDA0`, `CUDA1`, `Vulkan0`, ...), in CUDA's order unless told otherwise, and a build can see devices the probe
//! does not list (a Vulkan build sees every card, also an integrated one). The numbers of the two lists are therefore not the same
//! thing.
//!
//! * A CUDA build is started with `CUDA_DEVICE_ORDER=PCI_BUS_ID` (the order `nvidia-smi` uses) and `--device CUDA<n>,CUDA<m>`, the
//!   numbers of the probed cards of the launch's **effective** set (see [`crate::gpuplan`]), and only after the build's own
//!   `--list-devices` showed the same cards in the same order as the probe.
//! * A Vulkan build is bound the same way when its `--list-devices` names exactly the probed cards, in the same order.
//! * When the build's device list cannot be matched to the probe, [`GpuBinding::Unmappable`] says why. The launch then gets no
//!   `--device`, so the engine picks the cards itself: the plan's video memory is marked **unknown** (never the requested cards'
//!   sum), the warning says so, and nothing is refused for it — a refusal is for a confirmed no (`crate::fit`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::hardware::{GpuSet, GpuVendor, HardwareFacts};
use crate::types::Backend;

/// One device line of `llama-server --list-devices`: `  CUDA0: NVIDIA GeForce RTX 5070 Ti (16275 MiB, 15037 MiB free)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendDevice {
    /// `CUDA0`, `Vulkan1`, ...
    pub id: String,
    pub name: String,
}

/// How a GPU launch is tied to the probed cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuBinding {
    /// Nothing to bind: a CPU build, an engine that takes the probe's index itself (Strata), no card was probed, or no card was
    /// selected.
    Unneeded,
    /// Start the engine on these backend devices (`--device CUDA1`, `--device CUDA0,CUDA1`) with the PCI bus order.
    Devices(Vec<String>),
    /// The probed cards cannot be matched to the devices of the backend; the sentence says why.
    Unmappable(String),
}

impl GpuBinding {
    /// One device, the common case of a one-card launch.
    pub fn one(id: impl Into<String>) -> GpuBinding {
        GpuBinding::Devices(vec![id.into()])
    }

    /// The backend device ids, empty for [`GpuBinding::Unneeded`] and [`GpuBinding::Unmappable`].
    pub fn ids(&self) -> &[String] {
        match self {
            GpuBinding::Devices(v) => v,
            _ => &[],
        }
    }
}

/// The environment variable that makes CUDA number the cards the way `nvidia-smi` does.
pub const CUDA_ORDER: (&str, &str) = ("CUDA_DEVICE_ORDER", "PCI_BUS_ID");

/// The devices in the text `--list-devices` prints (the `Available devices:` block). The CPU is not a device here.
pub fn parse_list_devices(text: &str) -> Vec<BackendDevice> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (id, rest) = line.split_once(':')?;
            let id = id.trim();
            let digits = id.trim_start_matches(|c: char| c.is_ascii_alphabetic());
            if id.len() == digits.len() || digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) || id.starts_with("CPU") {
                return None;
            }
            let name = rest.rsplit_once(" (").map_or(rest, |(n, _)| n).trim();
            (!name.is_empty()).then(|| BackendDevice { id: id.to_string(), name: name.to_string() })
        })
        .collect()
}

/// Decides the binding of a build from what it lists and what the probe saw, for the cards of `set`. Pure, so the decision is
/// tested without a GPU.
///
/// `prefix` is the backend's device prefix (`CUDA`, `Vulkan`). The build's devices of that prefix are compared with the probed
/// cards of that vendor, position by position: when the names agree, the selected cards are bound to the devices at their
/// positions. A build that lists devices the probe does not (or other names at the same place) cannot be matched, and says so.
pub fn bind_backend(listed: &[BackendDevice], hw: &HardwareFacts, set: &GpuSet, prefix: &str, vendor: GpuVendor) -> GpuBinding {
    if set.is_empty() {
        return GpuBinding::Unneeded;
    }
    let listed: Vec<&BackendDevice> = listed.iter().filter(|d| d.id.starts_with(prefix)).collect();
    let probed: Vec<&crate::hardware::GpuFacts> = hw.gpus.iter().filter(|g| g.vendor == vendor).collect();
    if listed.len() < set.len() || listed.len() != probed.len() {
        return GpuBinding::Unmappable(format!(
            "This llama.cpp build sees {} {prefix} graphics device{} and Plinth read {} {vendor} card{}, so Plinth cannot tell which device is the card whose free video memory it read.",
            listed.len(),
            if listed.len() == 1 { "" } else { "s" },
            probed.len(),
            if probed.len() == 1 { "" } else { "s" },
            vendor = vendor_word(vendor),
        ));
    }
    for (i, (d, g)) in listed.iter().zip(&probed).enumerate() {
        if !d.id.starts_with(prefix) || !d.name.trim().eq_ignore_ascii_case(g.name.trim()) {
            return GpuBinding::Unmappable(format!(
                "Device {i} of this llama.cpp build is {} ({}) but Plinth read {} there, so Plinth cannot tell which device is the card whose free video memory it read.",
                d.id, d.name, g.name
            ));
        }
    }
    let ids: Vec<String> = hw.vendor_indices(set).into_iter().filter_map(|i| listed.get(i).map(|d| d.id.clone())).collect();
    if ids.len() != set.len() {
        return GpuBinding::Unmappable(format!(
            "Plinth chose {}{} {}, and this build lists {} {prefix} device{}.",
            set.len(),
            if set.len() == 1 { " card" } else { " cards" },
            set.names(hw).join(" + "),
            listed.len(),
            if listed.len() == 1 { "" } else { "s" },
        ));
    }
    GpuBinding::Devices(ids)
}

fn vendor_word(vendor: GpuVendor) -> &'static str {
    match vendor {
        GpuVendor::Nvidia => "NVIDIA",
        GpuVendor::Amd => "AMD",
        GpuVendor::Intel => "Intel",
        GpuVendor::Other => "other-vendor",
    }
}

/// [`bind_backend`] for CUDA, the backend this matching was written for (see the module's doc).
pub fn bind_cuda(listed: &[BackendDevice], hw: &HardwareFacts, set: &GpuSet) -> GpuBinding {
    bind_backend(listed, hw, set, "CUDA", GpuVendor::Nvidia)
}

/// The binding of a llama.cpp build: CPU needs none, a CUDA build is listed and matched, a Vulkan build is matched by name when
/// its own device list is the probe's, any other backend cannot be matched at all.
pub fn bind_llama_build(backend: Backend, build_dir: &Path, server_exe: &Path, hw: &HardwareFacts, set: &GpuSet) -> GpuBinding {
    if set.is_empty() || backend == Backend::Cpu {
        return GpuBinding::Unneeded;
    }
    match list_devices_in(backend, build_dir, server_exe) {
        Ok(listed) => bind_from(backend, &listed, hw, set),
        Err(why) => GpuBinding::Unmappable(format!("Plinth could not list the graphics devices of this llama.cpp build ({why}), so it cannot tell which one is the card whose free video memory it read.")),
    }
}

/// Whether a device list contains a device of `backend`'s own kind (`CUDA0` for CUDA builds, `Vulkan0` for Vulkan).
/// A backend with no device list of its own keeps any remembered answer.
pub fn list_has_backend_device(devices: &[BackendDevice], backend: Backend) -> bool {
    let prefix = match backend {
        Backend::Cuda12 | Backend::Cuda13 => "CUDA",
        Backend::Vulkan => "Vulkan",
        _ => return true,
    };
    devices.iter().any(|d| {
        d.id.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix))
    })
}

/// [`bind_llama_build`] from what a start already wrote down, without running anything: `None` when this build's device list has
/// not been read yet. A **preview** uses it so that its command line is the one a start writes (the same `--device CUDA<n>` and the
/// same figures), instead of a guess about the numbers llama.cpp gives its cards.
pub fn known_binding(backend: Backend, build_dir: &Path, server_exe: &Path, hw: &HardwareFacts, set: &GpuSet) -> Option<GpuBinding> {
    if set.is_empty() || backend == Backend::Cpu {
        return Some(GpuBinding::Unneeded);
    }
    let listed = known_devices_in(build_dir, server_exe)?;
    Some(bind_from(backend, &listed, hw, set))
}

/// What a build's own device list means for the probed cards (`bind_llama_build`'s answer once the list is known).
pub fn bind_from(backend: Backend, listed: &[BackendDevice], hw: &HardwareFacts, set: &GpuSet) -> GpuBinding {
    if set.is_empty() {
        return GpuBinding::Unneeded;
    }
    let vendor = backend.gpu_vendor();
    match backend {
        Backend::Cpu => GpuBinding::Unneeded,
        Backend::Cuda12 | Backend::Cuda13 => bind_cuda(listed, hw, set),
        Backend::Vulkan => match vendor {
            Some(v) => bind_backend(listed, hw, set, "Vulkan", v),
            None => GpuBinding::Unmappable(
                "A Vulkan build of llama.cpp numbers its devices in its own order and may also see cards Plinth does not read, so Plinth cannot tell which one is the card whose free video memory it read.".into(),
            ),
        },
        // A HIP or SYCL package is not a llama.cpp build; nothing bundles one with llama.cpp, so this is unreachable from
        // the adapter and is answered the way an unmappable backend is rather than by panicking.
        Backend::HipRdna1 | Backend::HipRdna2 | Backend::HipRdna3 | Backend::HipRdna4 | Backend::HipIgpu | Backend::Sycl => {
            GpuBinding::Unmappable(format!("A {} build is not one this binding knows how to list.", backend.label()))
        }
    }
}

type Key = (PathBuf, u64, Option<SystemTime>);

/// The device list a build printed, written down in the build's library folder so that a **preview** can name the same
/// `--device CUDA<n>` a start does without running the build (`plinth-devices-<exe file name>.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DevicesAnswer {
    exe: PathBuf,
    bytes: u64,
    /// Nanoseconds since the Unix epoch, as the file's own metadata reports it (0 when the platform does not say).
    modified_ns: u64,
    devices: Vec<BackendDevice>,
}

fn modified_ns(meta: &std::fs::Metadata) -> u64 {
    meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos().min(u128::from(u64::MAX)) as u64)
}

/// `<build dir>/plinth-devices-<exe file name>.json`, with the file name made safe for the filesystem.
fn answer_path(build_dir: &Path, server_exe: &Path) -> PathBuf {
    let name: String = server_exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    build_dir.join(format!("plinth-devices-{name}.json"))
}

/// What a start already read from this build's `--list-devices`, when one has: never runs the build. Looked for in this process
/// first, then in the build's library folder.
pub fn known_devices_in(build_dir: &Path, server_exe: &Path) -> Option<Vec<BackendDevice>> {
    let meta = std::fs::metadata(server_exe).ok()?;
    let key: Key = (server_exe.to_path_buf(), meta.len(), meta.modified().ok());
    if let Some(v) = cache().lock().unwrap().get(&key) {
        return Some(v.clone());
    }
    let text = std::fs::read_to_string(answer_path(build_dir, server_exe)).ok()?;
    let a: DevicesAnswer = serde_json::from_str(&text).ok()?;
    if a.exe != server_exe || a.bytes != meta.len() || a.modified_ns != modified_ns(&meta) {
        return None;
    }
    cache().lock().unwrap().insert(key, a.devices.clone());
    Some(a.devices)
}

fn cache() -> &'static Mutex<HashMap<Key, Vec<BackendDevice>>> {
    static C: std::sync::OnceLock<Mutex<HashMap<Key, Vec<BackendDevice>>>> = std::sync::OnceLock::new();
    C.get_or_init(Default::default)
}

/// Test-only: remember what a build's `--list-devices` printed, so a test can drive a preview without running an engine. The file must
/// exist (the cache is keyed by its path, size and modification time, exactly like a real answer).
#[cfg(test)]
pub(crate) fn remember_devices(server_exe: &Path, devices: Vec<BackendDevice>) {
    if let Ok(meta) = std::fs::metadata(server_exe) {
        cache().lock().unwrap().insert((server_exe.to_path_buf(), meta.len(), meta.modified().ok()), devices);
    }
}

/// Records a `--list-devices` answer read through a [`crate::contract::ProbeRunner`], so that the
/// preview path (which runs nothing) can name the same devices. The answer is also written into the
/// build folder; a read-only build folder only means the next process asks again.
pub(crate) fn remember_devices_answer(build_dir: &Path, server_exe: &Path, devices: Vec<BackendDevice>) {
    if let Ok(meta) = std::fs::metadata(server_exe) {
        cache().lock().unwrap().insert((server_exe.to_path_buf(), meta.len(), meta.modified().ok()), devices.clone());
        let answer = DevicesAnswer { exe: server_exe.to_path_buf(), bytes: meta.len(), modified_ns: modified_ns(&meta), devices };
        if let Ok(text) = serde_json::to_string(&answer) {
            let _ = std::fs::write(answer_path(build_dir, server_exe), text);
        }
    }
}

/// A remembered answer is reused while it names a device of the build's own backend. An empty or other-backend
/// list is asked again and replaces the saved answer (adding the CUDA runtime files beside the executable does not
/// change the executable's own metadata, so an old empty answer must not be kept forever).
pub(crate) fn cached_or_probe(
    backend: Backend,
    build_dir: &Path,
    server_exe: &Path,
    probe: impl FnOnce() -> Result<Vec<BackendDevice>, String>,
) -> Result<Vec<BackendDevice>, String> {
    if let Some(known) = known_devices_in(build_dir, server_exe) {
        if list_has_backend_device(&known, backend) {
            return Ok(known);
        }
    }
    let devices = probe()?;
    remember_devices_answer(build_dir, server_exe, devices.clone());
    Ok(devices)
}

/// Runs `<server> --list-devices` (a few seconds at most, no model is loaded) and writes the answer into the build's folder for a
/// later preview. A good answer is remembered per file; a list with no device for the build's own backend is asked
/// again at the next start/import and the new answer is saved.
pub fn list_devices_in(backend: Backend, build_dir: &Path, server_exe: &Path) -> Result<Vec<BackendDevice>, String> {
    std::fs::metadata(server_exe).map_err(|e| format!("{}: {e}", server_exe.display()))?;
    cached_or_probe(backend, build_dir, server_exe, || probe_list_devices(server_exe))
}

fn probe_list_devices(server_exe: &Path) -> Result<Vec<BackendDevice>, String> {
    plinth_runtime::dialogs::no_system_error_dialogs();
    let mut cmd = std::process::Command::new(server_exe);
    cmd.arg("--list-devices").env(CUDA_ORDER.0, CUDA_ORDER.1).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    // On Linux the build's libraries sit beside the server, not on the loader's path.
    if !cfg!(windows) {
        if let Some(dir) = server_exe.parent() {
            let mut dirs = vec![dir.to_path_buf()];
            if let Some(have) = std::env::var_os("LD_LIBRARY_PATH") {
                dirs.extend(std::env::split_paths(&have));
            }
            if let Ok(v) = std::env::join_paths(dirs) {
                cmd.env("LD_LIBRARY_PATH", v);
            }
        }
    }
    if let Some(dir) = server_exe.parent() {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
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
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if t0.elapsed() < Duration::from_secs(30) => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("it did not answer in 30 seconds".into());
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let text = reader.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("it exited with {status}"));
    }
    Ok(parse_list_devices(&text))
}

/// [`list_devices_in`] with the answer written beside the executable (a build with no library folder at hand).
pub fn list_devices(backend: Backend, server_exe: &Path) -> Result<Vec<BackendDevice>, String> {
    list_devices_in(backend, server_exe.parent().unwrap_or(Path::new(".")), server_exe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{Devices, GpuFacts, GpuVendor};

    fn card(name: &str, total: u64) -> GpuFacts {
        GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: total, vram_free_mib: Some(total / 2), compute_capability: None, driver_version: None, uuid: None }
    }
    fn hw(cards: Vec<GpuFacts>) -> HardwareFacts {
        HardwareFacts { gpus: cards, ram_total_bytes: 32 << 30, ram_free_bytes: Some(16 << 30) }
    }
    /// The set a launch uses on a CUDA build: every NVIDIA card (the default, `Devices::Auto`).
    fn all(hw: &HardwareFacts) -> GpuSet {
        hw.select_gpus(&Devices::Auto, Some(GpuVendor::Nvidia))
    }

    #[test]
    fn the_device_list_of_llama_server_is_read() {
        let text = "ggml_cuda_init: found 1 CUDA devices\nAvailable devices:\n  CUDA0: NVIDIA GeForce RTX 5070 Ti (16275 MiB, 15037 MiB free)\n  Vulkan1: Intel(R) UHD Graphics (8000 MiB, 7000 MiB free)\n";
        assert_eq!(
            parse_list_devices(text),
            [
                BackendDevice { id: "CUDA0".into(), name: "NVIDIA GeForce RTX 5070 Ti".into() },
                BackendDevice { id: "Vulkan1".into(), name: "Intel(R) UHD Graphics".into() }
            ]
        );
        assert!(parse_list_devices("Available devices:\n").is_empty());
    }

    #[test]
    fn an_empty_remembered_list_is_asked_again_and_replaced_when_a_device_appears() {
        let t = tempfile::tempdir().unwrap();
        let exe = t.path().join("llama-server.exe");
        std::fs::write(&exe, b"exe").unwrap();
        remember_devices_answer(t.path(), &exe, Vec::new());
        assert!(known_devices_in(t.path(), &exe).is_some_and(|v| v.is_empty()));
        // Adding the CUDA runtime files beside the executable does not change the executable's own metadata.
        for name in crate::llama_cpp::gpu_warning::cuda_runtime_files(13) {
            std::fs::write(t.path().join(name), b"dll").unwrap();
        }
        let calls = std::cell::Cell::new(0);
        let got = cached_or_probe(Backend::Cuda13, t.path(), &exe, || {
            calls.set(calls.get() + 1);
            Ok(vec![BackendDevice { id: "CUDA0".into(), name: "RTX 5070 Ti".into() }])
        })
        .unwrap();
        assert_eq!(calls.get(), 1, "an empty remembered list asks again");
        assert_eq!(got[0].id, "CUDA0");
        assert_eq!(known_devices_in(t.path(), &exe).unwrap()[0].id, "CUDA0", "the new answer is saved");
        let got_again = cached_or_probe(Backend::Cuda13, t.path(), &exe, || panic!("a list with CUDA0 is reused")).unwrap();
        assert_eq!(got_again[0].id, "CUDA0");
        assert!(list_has_backend_device(&got, Backend::Cuda13));
        assert!(!list_has_backend_device(&got, Backend::Vulkan));
        assert!(!list_has_backend_device(&[], Backend::Cuda12));
        assert!(list_has_backend_device(&[BackendDevice { id: "Vulkan1".into(), name: "Intel".into() }], Backend::Vulkan));
    }

    #[test]
    fn one_matching_card_is_bound_to_its_index() {
        let listed = parse_list_devices("  CUDA0: NVIDIA GeForce RTX 5070 Ti (16275 MiB, 15037 MiB free)");
        let h = hw(vec![card("NVIDIA GeForce RTX 5070 Ti", 16303)]);
        assert_eq!(bind_cuda(&listed, &h, &all(&h)), GpuBinding::one("CUDA0"));
    }

    #[test]
    fn an_integrated_intel_card_is_not_part_of_the_cuda_device_list() {
        let listed = parse_list_devices("  CUDA0: RTX 5070 Ti (16303 MiB, 15000 MiB free)\n  Vulkan0: Intel UHD (2048 MiB, 1024 MiB free)");
        let mut intel = card("Intel UHD", 2048);
        intel.vendor = GpuVendor::Intel;
        let h = hw(vec![intel, card("RTX 5070 Ti", 16303)]);
        assert_eq!(bind_cuda(&listed, &h, &all(&h)), GpuBinding::one("CUDA0"));
    }

    #[test]
    fn two_cards_are_bound_together_and_so_is_one_of_them_chosen_by_hand() {
        let listed = parse_list_devices("  CUDA0: Small (8000 MiB, 1 MiB free)\n  CUDA1: Big (24000 MiB, 1 MiB free)");
        let h = hw(vec![card("Small", 8000), card("Big", 24000)]);
        // the default: every card the build and the probe agree on, in the probe's order
        assert_eq!(bind_cuda(&listed, &h, &all(&h)), GpuBinding::Devices(vec!["CUDA0".into(), "CUDA1".into()]));
        // an explicit choice names only that card
        let one = h.select_gpus(&Devices::Cards(vec![1]), Some(GpuVendor::Nvidia));
        assert_eq!(bind_cuda(&listed, &h, &one), GpuBinding::one("CUDA1"));
    }

    #[test]
    fn a_backend_that_sees_more_devices_than_the_probe_cannot_be_mapped() {
        let listed = parse_list_devices("  CUDA0: NVIDIA GeForce RTX 5070 Ti (16275 MiB, 15037 MiB free)\n  CUDA1: NVIDIA GeForce RTX 3060 (12000 MiB, 11000 MiB free)");
        let h = hw(vec![card("NVIDIA GeForce RTX 5070 Ti", 16303)]);
        match bind_cuda(&listed, &h, &all(&h)) {
            GpuBinding::Unmappable(why) => assert!(why.contains("sees 2 CUDA") && why.contains("read 1 NVIDIA card"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_different_name_at_the_same_place_cannot_be_mapped() {
        let listed = parse_list_devices("  CUDA0: NVIDIA GeForce RTX 3060 (12000 MiB, 11000 MiB free)");
        let h = hw(vec![card("NVIDIA GeForce RTX 5070 Ti", 16303)]);
        assert!(matches!(bind_cuda(&listed, &h, &all(&h)), GpuBinding::Unmappable(_)));
    }

    #[test]
    fn a_vulkan_build_is_matched_when_its_own_list_is_the_probe_s_and_a_cpu_build_needs_no_binding() {
        let h = hw(vec![card("NVIDIA GeForce RTX 5070 Ti", 16303)]);
        let set = all(&h);
        // this path lists devices only after running the build; a path that cannot be run is the existing "cannot be listed" answer
        assert!(matches!(bind_llama_build(Backend::Vulkan, Path::new("."), Path::new("D:/definitely/not/there/llama-server.exe"), &h, &set), GpuBinding::Unmappable(_)));
        assert_eq!(bind_llama_build(Backend::Cpu, Path::new("."), Path::new("x"), &h, &set), GpuBinding::Unneeded);
        // no probed card, or no card selected: nothing to bind (the fit check refuses a GPU start with no card on its own)
        let none = hw(vec![]);
        assert_eq!(bind_llama_build(Backend::Cuda12, Path::new("."), Path::new("x"), &none, &all(&none)), GpuBinding::Unneeded);
        assert_eq!(bind_llama_build(Backend::Cuda12, Path::new("."), Path::new("x"), &h, &GpuSet::default()), GpuBinding::Unneeded);
    }

    #[test]
    fn a_build_that_cannot_be_run_cannot_be_mapped() {
        let h = hw(vec![card("NVIDIA GeForce RTX 5070 Ti", 16303)]);
        let set = all(&h);
        assert!(matches!(bind_llama_build(Backend::Cuda12, Path::new("."), Path::new("D:/definitely/not/there/llama-server.exe"), &h, &set), GpuBinding::Unmappable(_)));
    }
}
