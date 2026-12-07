//! Windows Job Object: every process assigned to it dies when the job handle closes, which
//! happens when Plinth exits for any reason (including a crash or `taskkill`).
//!
//! A job can also carry memory limits ([`MemoryLimits`]), used for every conversion Plinth starts. The contract of those limits
//! (what is limited, when the limit starts to hold, what happens when it cannot be applied) is in `docs/conversion-memory.md`:
//!
//! * [`JobObject::spawn`] starts a program **suspended**, puts it into the job, applies the working-set ceiling and only then
//!   lets it run, so the limit holds from its first instruction.
//! * A process the program starts is in the job too (a job is inherited). The kernel tells the job's watcher about every new
//!   member the moment it joins, and the watcher sets the ceiling on it right then; a poll ([`JobObject::limit_working_sets`]) is
//!   the backstop. A member whose ceiling cannot be set is a failure ([`JobObject::limit_failure`]), never ignored.
//! * The private-memory limit is the job's own (`JOB_OBJECT_LIMIT_PROCESS_MEMORY`) and applies to every member from creation.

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

/// The least a working-set ceiling can be: a conversion program needs about this much for its interpreter, the libraries and its
/// buffers before it can do anything, and a ceiling below it only makes the program page itself to death.
pub const WORKING_SET_FLOOR: u64 = 2 * GIB;
/// The most a working-set ceiling is, whatever the RAM: the mapped GGUF shards are read once and need not stay resident.
pub const WORKING_SET_CEILING: u64 = 8 * GIB;

impl MemoryLimits {
    /// The limits of a conversion: working set a quarter of the RAM, never below [`WORKING_SET_FLOOR`] (2 GiB, which on a PC with
    /// less than 8 GiB of RAM is more than a quarter) and never above [`WORKING_SET_CEILING`] (8 GiB); private memory 8 GiB.
    pub fn for_conversion(total_ram: u64) -> Self {
        Self { working_set_max: (total_ram / 4).clamp(WORKING_SET_FLOOR, WORKING_SET_CEILING), private_max: 8 * GIB }
    }
}

#[cfg(windows)]
mod imp {
    use std::collections::HashSet;
    use std::ffi::c_void;
    use std::process::{Child, Command};
    use std::sync::{Arc, Mutex};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::IO::{CreateIoCompletionPort, GetQueuedCompletionStatus, PostQueuedCompletionStatus, OVERLAPPED};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectAssociateCompletionPortInformation, JobObjectExtendedLimitInformation, QueryInformationJobObject,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_ASSOCIATE_COMPLETION_PORT, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    };
    use super::{MemoryLimits, SpawnError};

    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    /// The completion key of the job's port; a packet with another key (or the stop packet) is not a job message.
    const KEY_JOB: usize = 0x504a;
    /// JOB_OBJECT_MSG_NEW_PROCESS from winnt.h (windows-sys does not export it).
    const JOB_OBJECT_MSG_NEW_PROCESS: u32 = 6;
    const KEY_STOP: usize = 0x504b;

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

    /// Sets the ceiling on the process with this id (opened here, closed here).
    fn set_working_set_of_pid(pid: u32, max: u64) -> std::io::Result<()> {
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA};
        // SAFETY: the handle is opened and closed here.
        unsafe {
            let p = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let r = set_hard_working_set(p, max);
            CloseHandle(p);
            r
        }
    }

    fn pid_of(process: HANDLE) -> Option<u32> {
        // SAFETY: plain FFI call on a handle the caller owns.
        let pid = unsafe { windows_sys::Win32::System::Threading::GetProcessId(process) };
        (pid != 0).then_some(pid)
    }

    /// Process ids that are in the job now (at most 64).
    fn job_pids(job: HANDLE) -> Vec<u32> {
        use windows_sys::Win32::System::JobObjects::JobObjectBasicProcessIdList;
        // header (two u32) followed by room for 64 ids
        let mut buf = [0usize; 1 + 64];
        let mut ret = 0u32;
        // SAFETY: the buffer is large enough for the declared length and outlives the call.
        let ok = unsafe { QueryInformationJobObject(job, JobObjectBasicProcessIdList, buf.as_mut_ptr() as *mut c_void, std::mem::size_of_val(&buf) as u32, &mut ret) };
        if ok == 0 {
            return Vec::new();
        }
        let n = (buf[0] >> 32) as u32; // NumberOfProcessIdsInList is the second u32 of the first usize
        buf[1..].iter().take(n as usize).map(|&p| p as u32).collect()
    }

    /// What the job's owner and its watcher share.
    struct Shared {
        limits: Option<MemoryLimits>,
        /// Processes that already have the working-set ceiling.
        limited: Mutex<HashSet<u32>>,
        /// The first process whose ceiling could not be set, and why.
        failure: Mutex<Option<String>>,
    }

    impl Shared {
        /// Gives a member of the job its ceiling once. A process that has left the job meanwhile is not a failure; one that is
        /// still in it and cannot be limited is.
        fn limit_member(&self, job: HANDLE, pid: u32) {
            let Some(l) = self.limits else { return };
            if !self.limited.lock().unwrap().insert(pid) {
                return;
            }
            if let Err(e) = set_working_set_of_pid(pid, l.working_set_max) {
                if job_pids(job).contains(&pid) {
                    let mut f = self.failure.lock().unwrap();
                    if f.is_none() {
                        *f = Some(format!("the working-set limit could not be set on process {pid}: {e}"));
                    }
                }
            }
        }
    }

    pub struct JobObject {
        h: HANDLE,
        shared: Arc<Shared>,
        /// The port the kernel posts "a process joined the job" to, and the thread that reads it.
        port: HANDLE,
        watcher: Option<std::thread::JoinHandle<()>>,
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
                    // (error 1314), so the working set ceiling is set on each process instead: on a spawned program before it
                    // runs (`spawn`), on every other member by the watcher the moment it joins
                    info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
                    info.ProcessMemoryLimit = l.private_max as usize;
                }
                let ok = SetInformationJobObject(h, JobObjectExtendedLimitInformation, &info as *const _ as *const c_void, std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32);
                if ok == 0 {
                    let e = std::io::Error::last_os_error();
                    CloseHandle(h);
                    return Err(e);
                }
                let shared = Arc::new(Shared { limits, limited: Default::default(), failure: Default::default() });
                let mut me = Self { h, shared, port: std::ptr::null_mut(), watcher: None };
                if limits.is_some() {
                    // a failure here drops `me`, which closes the job
                    me.start_watcher()?;
                }
                Ok(me)
            }
        }

        /// Associates a completion port with the job and starts the thread that limits every process the moment it joins.
        fn start_watcher(&mut self) -> std::io::Result<()> {
            // SAFETY: plain FFI calls; the port handle is closed by `Drop`.
            unsafe {
                let port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1);
                if port.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let assoc = JOBOBJECT_ASSOCIATE_COMPLETION_PORT { CompletionKey: KEY_JOB as *mut c_void, CompletionPort: port };
                if SetInformationJobObject(self.h, JobObjectAssociateCompletionPortInformation, &assoc as *const _ as *const c_void, std::mem::size_of::<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>() as u32) == 0 {
                    let e = std::io::Error::last_os_error();
                    CloseHandle(port);
                    return Err(e);
                }
                self.port = port;
                let (shared, job, port_addr) = (self.shared.clone(), self.h as usize, port as usize);
                self.watcher = Some(std::thread::Builder::new().name("plinth-job-watcher".into()).spawn(move || {
                    let (job, port) = (job as HANDLE, port_addr as HANDLE);
                    loop {
                        let (mut what, mut key, mut ov): (u32, usize, *mut OVERLAPPED) = (0, 0, std::ptr::null_mut());
                        // SAFETY: valid out pointers; the port outlives this thread (`Drop` joins it before closing the port).
                        let ok = GetQueuedCompletionStatus(port, &mut what, &mut key, &mut ov, u32::MAX);
                        if ok == 0 && ov.is_null() {
                            return; // the port is gone
                        }
                        if key == KEY_STOP {
                            return;
                        }
                        if key == KEY_JOB && what == JOB_OBJECT_MSG_NEW_PROCESS {
                            shared.limit_member(job, ov as usize as u32);
                        }
                    }
                })?);
                Ok(())
            }
        }

        /// Puts a running process (by raw handle) into the job. With memory limits, the process gets its working-set ceiling too,
        /// and an error means it has none.
        pub fn assign(&self, process: *mut c_void) -> std::io::Result<()> {
            // SAFETY: `process` is a live process handle owned by the caller.
            if unsafe { AssignProcessToJobObject(self.h, process as HANDLE) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            if let Some(l) = self.shared.limits {
                set_hard_working_set(process as HANDLE, l.working_set_max)?;
                if let Some(pid) = pid_of(process as HANDLE) {
                    self.shared.limited.lock().unwrap().insert(pid);
                }
            }
            Ok(())
        }

        /// Starts `cmd` inside the job with its limits in force before it runs a single instruction: the process is created
        /// suspended, put into the job, given its working-set ceiling, and only then resumed. If any of that fails the process is
        /// killed without having run, and the error says why. `creation_flags` are the caller's (for example CREATE_NO_WINDOW).
        pub fn spawn(&self, cmd: &mut Command, creation_flags: u32) -> Result<Child, SpawnError> {
            use std::os::windows::io::AsRawHandle;
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(creation_flags | CREATE_SUSPENDED);
            let mut child = cmd.spawn().map_err(SpawnError::Start)?;
            let started = self.assign(child.as_raw_handle()).and_then(|()| resume_process(child.id()));
            if let Err(e) = started {
                let _ = child.kill();
                let _ = child.wait();
                return Err(SpawnError::Limit(e));
            }
            Ok(child)
        }

        /// The backstop of the watcher: gives the processes that joined the job since the last call the working-set ceiling. Call
        /// it while the job runs. An error means a member has no ceiling (it could not be set), and the conversion has to stop;
        /// a process that is already gone is skipped.
        pub fn limit_working_sets(&self) -> Result<(), String> {
            if self.shared.limits.is_some() {
                for pid in self.pids() {
                    self.shared.limit_member(self.h, pid);
                }
            }
            match self.limit_failure() {
                Some(f) => Err(f),
                None => Ok(()),
            }
        }

        /// The first member of the job whose working-set ceiling could not be set, and why.
        pub fn limit_failure(&self) -> Option<String> {
            self.shared.failure.lock().unwrap().clone()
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
            job_pids(self.h)
        }

        /// Kills every process in the job now.
        pub fn terminate(&self) {
            // SAFETY: valid job handle.
            unsafe {
                TerminateJobObject(self.h, 1);
            }
        }
    }

    /// Lets a process that was created suspended run: its one thread is resumed.
    fn resume_process(pid: u32) -> std::io::Result<()> {
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32};
        use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
        // SAFETY: plain FFI calls; every handle opened here is closed here.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error());
            }
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            let mut resumed = 0;
            let mut more = Thread32First(snap, &mut entry) != 0;
            while more {
                if entry.th32OwnerProcessID == pid {
                    let t = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if !t.is_null() {
                        if ResumeThread(t) != u32::MAX {
                            resumed += 1;
                        }
                        CloseHandle(t);
                    }
                }
                more = Thread32Next(snap, &mut entry) != 0;
            }
            CloseHandle(snap);
            if resumed == 0 {
                return Err(std::io::Error::other(format!("the suspended process {pid} could not be resumed")));
            }
        }
        Ok(())
    }

    impl Drop for JobObject {
        fn drop(&mut self) {
            // SAFETY: closing our own handles; KILL_ON_JOB_CLOSE ends the processes. The watcher is told to stop and joined
            // before the port it reads is closed.
            unsafe {
                if let Some(w) = self.watcher.take() {
                    PostQueuedCompletionStatus(self.port, 0, KEY_STOP, std::ptr::null());
                    let _ = w.join();
                }
                if !self.port.is_null() {
                    CloseHandle(self.port);
                }
                CloseHandle(self.h);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::ffi::c_void;
    use std::process::{Child, Command};
    use super::SpawnError;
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
        pub fn limit_working_sets(&self) -> Result<(), String> {
            Ok(())
        }
        pub fn limit_failure(&self) -> Option<String> {
            None
        }
        pub fn assign(&self, _process: *mut c_void) -> std::io::Result<()> {
            Ok(())
        }
        pub fn spawn(&self, cmd: &mut Command, _creation_flags: u32) -> Result<Child, SpawnError> {
            cmd.spawn().map_err(SpawnError::Start)
        }
        pub fn terminate(&self) {}
        pub fn pids(&self) -> Vec<u32> {
            Vec::new()
        }
    }
}

/// Why [`JobObject::spawn`] did not give a running program.
#[derive(Debug)]
pub enum SpawnError {
    /// The program could not be started (not found, not executable).
    Start(std::io::Error),
    /// The program was started suspended but could not be put under the job's limits (or resumed): it was killed without running.
    Limit(std::io::Error),
}

impl std::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpawnError::Start(e) => write!(f, "{e}"),
            SpawnError::Limit(e) => write!(f, "the limits could not be put on the program: {e}"),
        }
    }
}

impl std::error::Error for SpawnError {}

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
        // the modes that start working at once need no go-ahead: the launcher has to hold them until the limits are on
        let at_once = matches!(mode.as_str(), "map_now" | "spawn_map");
        let mut line = String::new();
        if !at_once {
            std::io::stdin().lock().read_line(&mut line).unwrap();
        }
        let ws = || unsafe {
            let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
            c.WorkingSetSize as u64
        };
        let out = std::io::stdout();
        if mode == "spawn_map" {
            // a child of the job's child: it maps the file the moment it starts, and its numbers are what this process prints
            let child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "job::tests::the_job_child", "--nocapture", "--test-threads=1"])
                .env("PLINTH_JOB_CHILD", "map_now")
                .env("PLINTH_JOB_FILE", std::env::var("PLINTH_JOB_FILE").unwrap())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let o = child.wait_with_output().unwrap();
            writeln!(out.lock(), "grandchild {}", String::from_utf8_lossy(&o.stdout).replace('\n', " ")).unwrap();
        } else if mode == "map" || mode == "map_now" {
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

    /// Starts the child with [`JobObject::spawn`]: it is held suspended until the job has its limits, and it does not wait for
    /// any go-ahead (the modes `map_now` and `spawn_map`).
    fn spawn_child(job: &JobObject, mode: &str, file: &std::path::Path) -> Result<String, SpawnError> {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "job::tests::the_job_child", "--nocapture", "--test-threads=1"]).env("PLINTH_JOB_CHILD", mode).env("PLINTH_JOB_FILE", file).stdin(Stdio::null()).stdout(Stdio::piped());
        let child = job.spawn(&mut cmd, 0x0800_0000)?;
        let out = child.wait_with_output().map_err(SpawnError::Start)?;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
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
    fn a_program_started_by_the_job_stays_under_the_ceiling_from_its_first_page() {
        const MIB: u64 = 1 << 20;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big.bin");
        std::fs::File::create(&file).unwrap().set_len(1024 * MIB).unwrap();
        // it starts mapping and reading at once, with nobody to tell it to wait: the launcher is what holds it back
        let job = JobObject::with_memory_limits(MemoryLimits { working_set_max: 256 * MIB, private_max: 4096 * MIB }).unwrap();
        let out = spawn_child(&job, "map_now", &file).unwrap();
        let (max_ws, end_ws) = (field(&out, "max_ws"), field(&out, "end_ws"));
        assert!(max_ws < 384 * MIB && end_ws < 384 * MIB, "working set grew past the ceiling: {out}");
        assert_eq!(job.limit_failure(), None);
        // the control run, no limits: the same program keeps the whole map
        let free = JobObject::new().unwrap();
        assert!(field(&spawn_child(&free, "map_now", &file).unwrap(), "max_ws") > 700 * MIB);
    }

    #[test]
    fn a_process_started_by_a_member_of_the_job_is_limited_too() {
        const MIB: u64 = 1 << 20;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big.bin");
        std::fs::File::create(&file).unwrap().set_len(1024 * MIB).unwrap();
        let job = JobObject::with_memory_limits(MemoryLimits { working_set_max: 256 * MIB, private_max: 4096 * MIB }).unwrap();
        // the job's child starts a grandchild that maps the file at once; nothing polls (this test never calls limit_working_sets)
        let out = spawn_child(&job, "spawn_map", &file).unwrap();
        let g = out.split("grandchild").nth(1).unwrap_or_else(|| panic!("no grandchild report in {out:?}"));
        let (max_ws, end_ws) = (field(g, "max_ws"), field(g, "end_ws"));
        assert!(max_ws < 384 * MIB && end_ws < 384 * MIB, "the grandchild grew past the ceiling: {out}");
        assert_eq!(job.limit_failure(), None);
        // the control run: a grandchild of a job without limits keeps the whole map
        let free = JobObject::new().unwrap();
        let out = spawn_child(&free, "spawn_map", &file).unwrap();
        assert!(field(out.split("grandchild").nth(1).unwrap(), "max_ws") > 700 * MIB, "{out}");
    }

    #[test]
    fn a_program_whose_ceiling_cannot_be_set_does_not_run_at_all() {
        // a ceiling under the 200 KiB minimum is refused by Windows: the limit cannot be applied
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ran.txt");
        let job = JobObject::with_memory_limits(MemoryLimits { working_set_max: 100 * 1024, private_max: 1 << 30 }).unwrap();
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/C", &format!("echo ran> {}", marker.display())]).stdout(Stdio::null());
        let e = job.spawn(&mut cmd, 0x0800_0000).unwrap_err();
        assert!(matches!(e, SpawnError::Limit(_)), "{e}");
        std::thread::sleep(Duration::from_millis(500));
        assert!(!marker.exists(), "the program ran although its limit could not be applied");
        assert!(job.pids().is_empty(), "nothing is left in the job");
    }

    #[test]
    fn a_step_that_asks_for_more_private_memory_than_the_limit_is_refused() {
        const MIB: u64 = 1 << 20;
        let job = JobObject::with_memory_limits(MemoryLimits { working_set_max: 256 * MIB, private_max: 512 * MIB }).unwrap();
        assert!(run_child(&job, "alloc", None).contains("reserve_ok=false"));
        assert!(JobObject::new().map(|j| run_child(&j, "alloc", None)).unwrap().contains("reserve_ok=true"));
    }
}
