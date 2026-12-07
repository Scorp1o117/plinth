//! Windows Job Object: every process assigned to it dies when the job handle closes, which
//! happens when Plinth exits for any reason (including a crash or `taskkill`).
//!
//! A job can also carry memory limits ([`MemoryLimits`]), used for every conversion Plinth starts.

const GIB: u64 = 1 << 30;

/// Memory limits for the processes of a job (each process of the job, children included).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryLimits {
    /// Hard ceiling of a process' working set. Windows trims a process above it, so clean file-backed pages (a mapped source file)
    /// go back to the standby list early instead of draining free RAM.
    pub working_set_max: u64,
    /// Ceiling of a process' private memory (commit). A step that really needs more fails (see `Code::ConvertMemoryExceeded`).
    pub private_max: u64,
}

impl MemoryLimits {
    /// The limits of a conversion: working set min(8 GiB, a quarter of the RAM) and at least 2 GiB; private memory 8 GiB.
    pub fn for_conversion(total_ram: u64) -> Self {
        Self { working_set_max: (total_ram / 4).clamp(2 * GIB, 8 * GIB), private_max: 8 * GIB }
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
        TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    };
    use super::MemoryLimits;

    /// Windows trims a process above `max` (QUOTA_LIMITS_HARDWS_MAX_ENABLE), so a mapped file's clean pages do not pile up.
    fn set_hard_working_set(process: HANDLE, max: u64) -> std::io::Result<()> {
        use windows_sys::Win32::System::Memory::{SetProcessWorkingSetSizeEx, QUOTA_LIMITS_HARDWS_MAX_ENABLE, QUOTA_LIMITS_HARDWS_MIN_DISABLE};
        // SAFETY: plain FFI call on a handle the caller owns.
        let ok = unsafe { SetProcessWorkingSetSizeEx(process, 200 * 1024, max as usize, QUOTA_LIMITS_HARDWS_MAX_ENABLE | QUOTA_LIMITS_HARDWS_MIN_DISABLE) };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    fn pid_of(process: HANDLE) -> Option<u32> {
        // SAFETY: plain FFI call on a handle the caller owns.
        let pid = unsafe { windows_sys::Win32::System::Threading::GetProcessId(process) };
        (pid != 0).then_some(pid)
    }

    pub struct JobObject {
        h: HANDLE,
        limits: Option<MemoryLimits>,
        /// Processes that already have the working-set ceiling.
        limited: std::sync::Mutex<std::collections::HashSet<u32>>,
    }

    // SAFETY: a job handle is a kernel object handle, usable from any thread.
    unsafe impl Send for JobObject {}
    unsafe impl Sync for JobObject {}

    impl JobObject {
        /// Creates an unnamed job that kills its processes when the last handle closes.
        pub fn new() -> std::io::Result<Self> {
            Self::create(None)
        }

        /// [`Self::new`] with working-set and private-memory limits for every process in the job.
        pub fn with_memory_limits(limits: MemoryLimits) -> std::io::Result<Self> {
            Self::create(Some(limits))
        }

        fn create(limits: Option<MemoryLimits>) -> std::io::Result<Self> {
            // SAFETY: plain FFI calls with valid pointers to stack data.
            unsafe {
                let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if h.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if let Some(l) = limits {
                    // the job's own working-set limit (JOB_OBJECT_LIMIT_WORKINGSET) needs a privilege an ordinary user does not hold
                    // (error 1314), so the working set ceiling is set on each process instead, see `limit_working_sets`
                    info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
                    info.ProcessMemoryLimit = l.private_max as usize;
                }
                let ok = SetInformationJobObject(
                    h,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 {
                    let e = std::io::Error::last_os_error();
                    CloseHandle(h);
                    return Err(e);
                }
                Ok(Self { h, limits, limited: Default::default() })
            }
        }

        /// Puts a running process (by raw handle) into the job. With memory limits, the process gets its working-set ceiling too,
        /// and an error means it has none.
        pub fn assign(&self, process: *mut c_void) -> std::io::Result<()> {
            // SAFETY: `process` is a live process handle owned by the caller.
            if unsafe { AssignProcessToJobObject(self.h, process as HANDLE) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            if let Some(l) = self.limits {
                set_hard_working_set(process as HANDLE, l.working_set_max)?;
                if let Some(pid) = pid_of(process as HANDLE) {
                    self.limited.lock().unwrap().insert(pid);
                }
            }
            Ok(())
        }

        /// Gives the processes that joined the job since the last call (the child's own workers) the working-set ceiling. Call it
        /// while the job runs; a process that is already gone is skipped.
        pub fn limit_working_sets(&self) {
            use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA};
            let Some(l) = self.limits else { return };
            for pid in self.pids() {
                if !self.limited.lock().unwrap().insert(pid) {
                    continue;
                }
                // SAFETY: the handle is opened and closed here.
                unsafe {
                    let p = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    if !p.is_null() {
                        let _ = set_hard_working_set(p, l.working_set_max);
                        CloseHandle(p);
                    }
                }
            }
        }

        /// The most private memory any process of the job has used (0 if unknown).
        pub fn peak_process_memory(&self) -> u64 {
            // SAFETY: plain FFI call with a valid pointer to stack data.
            unsafe {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                let mut ret = 0u32;
                let ok = QueryInformationJobObject(
                    self.h,
                    JobObjectExtendedLimitInformation,
                    &mut info as *mut _ as *mut c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    &mut ret,
                );
                if ok == 0 { 0 } else { info.PeakProcessMemoryUsed as u64 }
            }
        }

        /// Process ids that are in the job now (at most 64).
        pub fn pids(&self) -> Vec<u32> {
            use windows_sys::Win32::System::JobObjects::JobObjectBasicProcessIdList;
            // header (two u32) followed by room for 64 ids
            let mut buf = [0usize; 1 + 64];
            let mut ret = 0u32;
            // SAFETY: the buffer is large enough for the declared length and outlives the call.
            let ok = unsafe {
                QueryInformationJobObject(
                    self.h,
                    JobObjectBasicProcessIdList,
                    buf.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(&buf) as u32,
                    &mut ret,
                )
            };
            if ok == 0 {
                return Vec::new();
            }
            let n = (buf[0] >> 32) as u32; // NumberOfProcessIdsInList is the second u32 of the first usize
            buf[1..].iter().take(n as usize).map(|&p| p as u32).collect()
        }

        /// Kills every process in the job now.
        pub fn terminate(&self) {
            // SAFETY: valid job handle.
            unsafe {
                TerminateJobObject(self.h, 1);
            }
        }
    }

    impl Drop for JobObject {
        fn drop(&mut self) {
            // SAFETY: closing our own handle; KILL_ON_JOB_CLOSE ends the processes.
            unsafe {
                CloseHandle(self.h);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::ffi::c_void;
    pub struct JobObject;
    impl JobObject {
        pub fn new() -> std::io::Result<Self> {
            Ok(Self)
        }
        pub fn with_memory_limits(_limits: super::MemoryLimits) -> std::io::Result<Self> {
            Ok(Self)
        }
        pub fn peak_process_memory(&self) -> u64 {
            0
        }
        pub fn limit_working_sets(&self) {}
        pub fn assign(&self, _process: *mut c_void) -> std::io::Result<()> {
            Ok(())
        }
        pub fn terminate(&self) {}
        pub fn pids(&self) -> Vec<u32> {
            Vec::new()
        }
    }
}

pub use imp::JobObject;

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    #[test]
    fn closing_the_job_kills_the_child() {
        let mut child = Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let job = JobObject::new().unwrap();
        job.assign(child.as_raw_handle()).unwrap();
        assert!(child.try_wait().unwrap().is_none(), "child should be running");
        drop(job);
        let t = Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(t.elapsed() < Duration::from_secs(5), "child survived the job");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn terminate_kills_the_child_but_job_stays_usable_to_drop() {
        let mut child = Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
        let job = JobObject::new().unwrap();
        job.assign(child.as_raw_handle()).unwrap();
        job.terminate();
        let t = Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(t.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn pids_lists_the_processes_in_the_job() {
        let mut child = Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
        let job = JobObject::new().unwrap();
        assert!(job.pids().is_empty());
        job.assign(child.as_raw_handle()).unwrap();
        assert_eq!(job.pids(), vec![child.id()]);
        job.terminate();
        let _ = child.wait();
    }

    #[test]
    fn the_conversion_limits_follow_the_ram() {
        let gib = 1u64 << 30;
        assert_eq!(MemoryLimits::for_conversion(64 * gib), MemoryLimits { working_set_max: 8 * gib, private_max: 8 * gib });
        assert_eq!(MemoryLimits::for_conversion(16 * gib).working_set_max, 4 * gib);
        assert_eq!(MemoryLimits::for_conversion(4 * gib).working_set_max, 2 * gib, "never under 2 GiB");
        assert_eq!(MemoryLimits::for_conversion(0).working_set_max, 2 * gib);
        assert_eq!(MemoryLimits::for_conversion(32 * gib).working_set_max, 8 * gib);
    }

    /// The child of the two tests below: this test binary again, told by `PLINTH_JOB_CHILD` what to do. It waits for a line on
    /// stdin (the parent has put it in the job by then).
    fn job_child() -> bool {
        use std::io::{BufRead, Write};
        use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, FILE_MAP_READ, PAGE_READONLY};
        use std::os::windows::ffi::OsStrExt;
        let Ok(mode) = std::env::var("PLINTH_JOB_CHILD") else { return false };
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).unwrap();
        let ws = || unsafe {
            let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
            c.WorkingSetSize as u64
        };
        let out = std::io::stdout();
        if mode == "map" {
            // map the whole file read-only and read every page, like model_sections.py does with a GGUF shard
            let path = std::env::var("PLINTH_JOB_FILE").unwrap();
            let wide: Vec<u16> = std::ffi::OsStr::new(&path).encode_wide().chain(Some(0)).collect();
            let len = std::fs::metadata(&path).unwrap().len() as usize;
            let mut max_ws = 0u64;
            let mut sum = 0u64;
            unsafe {
                let h: HANDLE = CreateFileW(wide.as_ptr(), 0x8000_0000, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
                assert!(!h.is_null() && h as isize != -1, "open");
                let m = CreateFileMappingW(h, std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null());
                assert!(!m.is_null(), "mapping");
                let v = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 0);
                assert!(!v.Value.is_null(), "view");
                let p = v.Value as *const u8;
                for off in (0..len).step_by(4096) {
                    sum += std::ptr::read_volatile(p.add(off)) as u64;
                    if off % (16 << 20) == 0 {
                        max_ws = max_ws.max(ws());
                    }
                }
            }
            writeln!(out.lock(), "max_ws={max_ws} end_ws={} sum={sum}", ws()).unwrap();
        } else {
            let mut v: Vec<u8> = Vec::new();
            let r = v.try_reserve_exact(1 << 30);
            writeln!(out.lock(), "reserve_ok={}", r.is_ok()).unwrap();
        }
        true
    }

    fn run_child(job: &JobObject, mode: &str, file: Option<&std::path::Path>) -> String {
        use std::io::Write;
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "job::tests::the_job_child", "--nocapture", "--test-threads=1"]).env("PLINTH_JOB_CHILD", mode).stdin(Stdio::piped()).stdout(Stdio::piped());
        if let Some(f) = file {
            cmd.env("PLINTH_JOB_FILE", f);
        }
        let mut child = cmd.spawn().unwrap();
        job.assign(child.as_raw_handle()).unwrap();
        writeln!(child.stdin.take().unwrap()).unwrap();
        let out = child.wait_with_output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn the_job_child() {
        job_child();
    }

    fn field(out: &str, name: &str) -> u64 {
        out.split_whitespace().find_map(|w| w.strip_prefix(&format!("{name}="))).unwrap_or_else(|| panic!("no {name} in {out:?}")).parse().unwrap()
    }

    #[test]
    fn a_big_file_mapped_read_only_stays_under_the_working_set_ceiling() {
        const MIB: u64 = 1 << 20;
        // 1 GiB, not written (the file is only made long), and a 256 MiB ceiling
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big.bin");
        std::fs::File::create(&file).unwrap().set_len(1024 * MIB).unwrap();
        let job = JobObject::with_memory_limits(MemoryLimits { working_set_max: 256 * MIB, private_max: 4096 * MIB }).unwrap();
        let out = run_child(&job, "map", Some(&file));
        let (max_ws, end_ws) = (field(&out, "max_ws"), field(&out, "end_ws"));
        assert!(max_ws < 384 * MIB && end_ws < 384 * MIB, "working set grew past the ceiling: {out}");
        // without the ceiling the same child keeps the whole map
        let free_job = JobObject::new().unwrap();
        let out = run_child(&free_job, "map", Some(&file));
        assert!(field(&out, "max_ws") > 700 * MIB, "the control run should keep the pages: {out}");
    }

    #[test]
    fn a_step_that_asks_for_more_private_memory_than_the_limit_is_refused() {
        const MIB: u64 = 1 << 20;
        let job = JobObject::with_memory_limits(MemoryLimits { working_set_max: 256 * MIB, private_max: 512 * MIB }).unwrap();
        assert!(run_child(&job, "alloc", None).contains("reserve_ok=false"));
        assert!(JobObject::new().map(|j| run_child(&j, "alloc", None)).unwrap().contains("reserve_ok=true"));
    }
}
