//! Windows Job Object: every process assigned to it dies when the job handle closes, which
//! happens when Plinth exits for any reason (including a crash or `taskkill`).
//!
//! A job can also carry memory limits ([`MemoryLimits`]), used for every conversion Plinth starts. The contract of those limits
//! (what is limited, when the limit starts to hold, what happens when it cannot be applied) is in `docs/conversion-memory.md`:
//!
//! * [`JobObject::spawn`] starts a program **suspended**, puts it into the job, applies the working-set ceiling and only then
//!   lets it run, so the limit holds from its first instruction.
//! * A process the program starts is in the job too (a job is inherited). The kernel tells the job's watcher about every new
//!   member the moment it joins, and the watcher sets the ceiling on it right then and keeps reading it back for 3 seconds
//!   (every millisecond at first), because the ceiling of a process that a launcher starts (the venv `python.exe` starts the
//!   real interpreter) was seen going back to the inherited soft limit milliseconds after it was set. A poll
//!   ([`JobObject::limit_working_sets`]) is the backstop and reads back every member each time, never remembering that one
//!   was limited. A member whose ceiling cannot be set is a failure ([`JobObject::limit_failure`]), never ignored.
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
/// The most a working-set ceiling is when nobody set one: half the installed RAM. It used to be a flat 8 GiB, and the evidence
/// in `docs/release-readiness.md` shows that ceiling **active for a whole conversion** (the converter sat at 7.9 GiB against it),
/// i.e. it re-read from disk what it could have kept mapped. Half the RAM with the same 2 GiB floor and the free-RAM stop
/// (`CONVERSION_FREE_RAM_FLOOR`) protects the PC just as well, and a person can raise it in `settings.json`.
pub const WORKING_SET_CEILING_SHARE: u64 = 2;
/// The private-memory (commit) ceiling when nobody set one. The measured peak of a conversion was 3.19 GiB, so this is 2.5x the
/// worst observed; a Strata step that needs more can be given more in `settings.json` (it used to fail with
/// `convert_memory_exceeded` and could not be raised).
pub const DEFAULT_PRIVATE_MAX: u64 = 8 * GIB;

impl MemoryLimits {
    /// The limits of a conversion with Plinth's own defaults: working set half the RAM, never below [`WORKING_SET_FLOOR`] (2 GiB,
    /// which on a PC with less than 4 GiB of RAM is more than half) and private memory [`DEFAULT_PRIVATE_MAX`].
    pub fn for_conversion(total_ram: u64) -> Self {
        Self::with_settings(total_ram, &plinth_runtime::EngineLimits::default())
    }

    /// [`MemoryLimits::for_conversion`] with the person's settings (`settings.json`): a MiB value replaces the share of the RAM
    /// or the private ceiling; an absent one (0 in the file) leaves Plinth's default. The floor and the installed RAM still bound
    /// the working-set ceiling.
    pub fn with_settings(total_ram: u64, s: &plinth_runtime::EngineLimits) -> Self {
        let working_set_max = match s.conversion_working_set_mib {
            Some(mib) => (mib << 20).max(WORKING_SET_FLOOR),
            None => (total_ram / WORKING_SET_CEILING_SHARE).max(WORKING_SET_FLOOR),
        };
        Self { working_set_max, private_max: s.conversion_private_mib.map_or(DEFAULT_PRIVATE_MAX, |mib| mib << 20) }
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::process::{Child, Command};
    use std::sync::{Arc, Mutex};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT};
    use windows_sys::Win32::System::IO::{CreateIoCompletionPort, GetQueuedCompletionStatus, PostQueuedCompletionStatus, OVERLAPPED};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectAssociateCompletionPortInformation, JobObjectBasicAccountingInformation,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject, TerminateJobObject, JOBOBJECT_ASSOCIATE_COMPLETION_PORT,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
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

    /// The working-set maximum and the quota flags a process has now (read back from the process, not from what was set).
    fn read_working_set(pid: u32) -> std::io::Result<(u64, u32)> {
        use windows_sys::Win32::System::Memory::GetProcessWorkingSetSizeEx;
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        // SAFETY: the handle is opened and closed here; the out pointers are valid stack data.
        unsafe {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let (mut min, mut max, mut flags) = (0usize, 0usize, 0u32);
            let ok = GetProcessWorkingSetSizeEx(p, &mut min, &mut max, &mut flags);
            let e = std::io::Error::last_os_error();
            CloseHandle(p);
            if ok == 0 {
                return Err(e);
            }
            Ok((max as u64, flags))
        }
    }

    /// Whether the process has the hard ceiling (at most `max`, enforced), read back from the process.
    fn has_ceiling(pid: u32, max: u64) -> bool {
        use windows_sys::Win32::System::Memory::QUOTA_LIMITS_HARDWS_MAX_ENABLE;
        matches!(read_working_set(pid), Ok((m, flags)) if m <= max && flags & QUOTA_LIMITS_HARDWS_MAX_ENABLE != 0)
    }

    /// What [`Shared::ensure_limited`] found.
    #[derive(Debug, PartialEq, Eq)]
    enum Member {
        /// The process has its ceiling (verified by reading it back).
        Limited,
        /// The process is no longer in the job (it ended): nothing to limit.
        Gone,
        /// The process is in the job and its ceiling could not be set (recorded as the job's failure).
        Failed,
    }

    /// What the job's owner and its watcher share.
    struct Shared {
        limits: Option<MemoryLimits>,
        /// The first process whose ceiling could not be set, and why.
        failure: Mutex<Option<String>>,
    }

    impl Shared {
        /// Makes sure a member of the job has its ceiling: reads it back and sets it again if it is not in force. This is done
        /// every time and never remembered, because a ceiling can be taken away after it was set (the ceiling of a process that
        /// a launcher starts, such as the venv `python.exe`, was seen going back to the inherited soft limit a few
        /// milliseconds after the watcher had set it). A process that has left the job meanwhile is not a failure; one that is
        /// still in it and cannot be limited is.
        fn ensure_limited(&self, job: HANDLE, pid: u32) -> Member {
            let Some(l) = self.limits else { return Member::Limited };
            if has_ceiling(pid, l.working_set_max) {
                return Member::Limited;
            }
            match set_working_set_of_pid(pid, l.working_set_max) {
                Ok(()) => Member::Limited,
                Err(e) => {
                    if !job_pids(job).contains(&pid) {
                        return Member::Gone;
                    }
                    let mut f = self.failure.lock().unwrap();
                    if f.is_none() {
                        *f = Some(format!("the working-set limit could not be set on process {pid}: {e}"));
                    }
                    Member::Failed
                }
            }
        }
    }

    /// How long the watcher keeps checking a new member after it joined, for a ceiling taken away again.
    const WATCH_NEW_MEMBER: std::time::Duration = std::time::Duration::from_secs(3);
    /// Within this time of its joining a member is checked every millisecond, then every 10 ms.
    const WATCH_FAST: std::time::Duration = std::time::Duration::from_millis(300);

    pub struct JobObject {
        h: HANDLE,
        shared: Arc<Shared>,
        /// The port the kernel posts "a process joined the job" to, and the thread that reads it.
        port: HANDLE,
        watcher: Option<std::thread::JoinHandle<()>>,
        /// For tests: the next assignment waits this long and fails.
        fail_assign: Option<std::time::Duration>,
        /// For tests: the query (and the terminate) fail for this long after the cleanup starts (see [`Self::start_failure_windows`]).
        fail_query: Option<std::time::Duration>,
        fail_terminate: Option<std::time::Duration>,
        /// When the cleanup started (the engine's root process exited). The test windows above are measured from here, so seconds spent
        /// getting the engine into its job and running cannot eat the window a test meant to see.
        fail_since: std::sync::Mutex<Option<std::time::Instant>>,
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
                let shared = Arc::new(Shared { limits, failure: Default::default() });
                let mut me = Self {
                    h,
                    shared,
                    port: std::ptr::null_mut(),
                    watcher: None,
                    fail_assign: None,
                    fail_query: None,
                    fail_terminate: None,
                    fail_since: std::sync::Mutex::new(None),
                };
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
                    // members that joined lately and are still checked: (pid, when it joined)
                    let mut recent: Vec<(u32, std::time::Instant)> = Vec::new();
                    loop {
                        let wait = match recent.iter().map(|(_, t)| t.elapsed()).min() {
                            None => u32::MAX,
                            Some(age) if age < WATCH_FAST => 1,
                            Some(_) => 10,
                        };
                        let (mut what, mut key, mut ov): (u32, usize, *mut OVERLAPPED) = (0, 0, std::ptr::null_mut());
                        // SAFETY: valid out pointers; the port outlives this thread (`Drop` joins it before closing the port).
                        let ok = GetQueuedCompletionStatus(port, &mut what, &mut key, &mut ov, wait);
                        if ok == 0 && ov.is_null() {
                            if std::io::Error::last_os_error().raw_os_error() != Some(WAIT_TIMEOUT as i32) {
                                return; // the port is gone
                            }
                            // nothing joined: look again at the recent members
                            recent.retain(|&(pid, since)| since.elapsed() < WATCH_NEW_MEMBER && shared.ensure_limited(job, pid) == Member::Limited);
                            continue;
                        }
                        if key == KEY_STOP {
                            return;
                        }
                        if key == KEY_JOB && what == JOB_OBJECT_MSG_NEW_PROCESS {
                            let pid = ov as usize as u32;
                            if shared.ensure_limited(job, pid) == Member::Limited {
                                recent.push((pid, std::time::Instant::now()));
                            }
                        }
                    }
                })?);
                Ok(())
            }
        }

        /// Puts a running process (by raw handle) into the job. With memory limits, the process gets its working-set ceiling too,
        /// and an error means it has none.
        pub fn assign(&self, process: *mut c_void) -> std::io::Result<()> {
            if let Some(d) = self.fail_assign {
                std::thread::sleep(d);
                return Err(std::io::Error::other("the job assignment was made to fail for a test"));
            }
            // SAFETY: `process` is a live process handle owned by the caller.
            if unsafe { AssignProcessToJobObject(self.h, process as HANDLE) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            if let Some(l) = self.shared.limits {
                set_hard_working_set(process as HANDLE, l.working_set_max)?;
            }
            Ok(())
        }

        /// Starts `cmd` inside the job with its limits in force before it runs a single instruction: the process is created
        /// suspended, put into the job, given its working-set ceiling, and only then resumed. If any of that fails the process is
        /// killed without having run, and the error says why. `creation_flags` are the caller's (for example CREATE_NO_WINDOW).
        pub fn spawn(&self, cmd: &mut Command, creation_flags: u32) -> Result<Child, SpawnError> {
            use std::os::windows::io::AsRawHandle;
            use std::os::windows::process::CommandExt;
            // A program that is not a program must come back as an error: with the parent's error mode a hard-error message box
            // stops `CreateProcessW` for ever, and it holds the process-wide start lock of std while it is up (see
            // `plinth_runtime::dialogs`). A start that cannot be made fails here, before anything is created.
            plinth_runtime::dialogs::no_system_error_dialogs();
            cmd.creation_flags(creation_flags | CREATE_SUSPENDED);
            let mut child = cmd.spawn().map_err(SpawnError::Start)?;
            let started = self.assign(child.as_raw_handle()).and_then(|()| resume_process(child.as_raw_handle()));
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
                    self.shared.ensure_limited(self.h, pid);
                }
            }
            match self.limit_failure() {
                Some(f) => Err(f),
                None => Ok(()),
            }
        }

        /// The members of the job that have no working-set ceiling in force right now, read back from each process (empty when
        /// the job has no limits). A member can show up here for a few milliseconds after it joined; the watcher and the poll
        /// put the ceiling on it again.
        pub fn unlimited_members(&self) -> Vec<u32> {
            match self.shared.limits {
                Some(l) => self.pids().into_iter().filter(|&p| !has_ceiling(p, l.working_set_max)).collect(),
                None => Vec::new(),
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

        /// The process-group leader this job tracks. Windows jobs have no leader concept (the kernel
        /// tracks membership), so this is always `None` there; the runner's port-ownership proof
        /// reads a Windows launch's claimed pids from [`JobObject::pids`] instead.
        pub fn leader_pid(&self) -> Option<u32> {
            None
        }

        /// Kills every process in the job now. A failure is returned, never hidden: the caller keeps the model's locks and tries
        /// again instead of taking "nothing was killed" for "nothing is running".
        pub fn terminate(&self) -> std::io::Result<()> {
            if self.failing(self.fail_terminate) {
                return Err(std::io::Error::other("TerminateJobObject was made to fail for a test"));
            }
            // SAFETY: valid job handle.
            let ok = unsafe { TerminateJobObject(self.h, 1) };
            if ok == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }

        /// For tests: every query call fails for `age`, counted from [`Self::start_failure_windows`] (until that is called it fails at
        /// once: a job that was made to fail did not answer before anything ran either).
        #[doc(hidden)]
        pub fn fail_query_for_tests(&mut self, age: std::time::Duration) {
            self.fail_query = Some(age);
        }

        /// For tests: every terminate call fails for `age`, counted from [`Self::start_failure_windows`].
        #[doc(hidden)]
        pub fn fail_terminate_for_tests(&mut self, age: std::time::Duration) {
            self.fail_terminate = Some(age);
        }

        /// For tests: starts the two windows above now. The supervisor calls this when the engine's root process has exited and the
        /// cleanup begins, so a window means "the job fails for this long of the cleanup" and not "... of a start that may have spent
        /// seconds getting the engine into its job and resumed": a window measured from the job's creation expires before the engine
        /// even runs on a machine with many threads, and then a test sees a cleanup that had already legitimately finished.
        #[doc(hidden)]
        pub fn start_failure_windows(&self) {
            *self.fail_since.lock().unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now());
        }

        /// Whether a test window makes this call fail right now.
        fn failing(&self, window: Option<std::time::Duration>) -> bool {
            let Some(age) = window else { return false };
            match *self.fail_since.lock().unwrap_or_else(|p| p.into_inner()) {
                Some(since) => since.elapsed() < age,
                None => true,
            }
        }

        /// For tests: the next [`assign`](Self::assign) waits `delay` and fails, as if the process could not be joined to its job.
        #[doc(hidden)]
        pub fn fail_assign_after_for_tests(&mut self, delay: std::time::Duration) {
            self.fail_assign = Some(delay);
        }

        /// How many processes the job holds right now, as the kernel accounts for them: 0 when every engine process - the root and
        /// any helper it spawned - has gone. The supervisor holds a model's locks until this is 0.
        pub fn active_processes(&self) -> std::io::Result<u32> {
            if self.failing(self.fail_query) {
                return Err(std::io::Error::other("QueryInformationJobObject was made to fail for a test"));
            }
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
            let mut len = 0u32;
            // SAFETY: a valid job handle, and `info` is a sized out parameter this call fills.
            let ok = unsafe {
                QueryInformationJobObject(
                    self.h,
                    JobObjectBasicAccountingInformation,
                    &mut info as *mut _ as *mut c_void,
                    std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    &mut len,
                )
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(info.ActiveProcesses)
        }
    }

    // ntdll's `NtResumeProcess`, declared here because neither `windows-sys` nor `windows` exports it. It is in every Windows
    // since NT 4.0, it is process-scoped (it resumes the threads of the one process whose handle it is given), and it is the
    // call Sysinternals' process tools use for the same job. See [`resume_process`] for why it replaces the machine-wide walk.
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtResumeProcess(process: HANDLE) -> i32;
    }

    /// Lets a process that was created suspended run: **every thread of that process** is resumed, one suspend count each (the
    /// effect of `ResumeThread` on each of its threads), through the process handle Plinth already holds for its own child.
    /// Nothing else on the machine is looked at. This used to take a snapshot of **every system thread**
    /// (`CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)`) and filter it by pid: 70-92 ms with 11 000 system threads, 430-500 ms
    /// with 41 000 and 2.2 s with 101 000, measured on this PC (`docs/evidence/resume-cost/`), so on a machine with many background
    /// threads every start and every resume waited seconds before the child ran its first instruction. The cost here does not grow
    /// with the machine.
    ///
    /// A failure is returned, never hidden: a handle without `PROCESS_SUSPEND_RESUME` (or a process that is already ending)
    /// answers with a failure status, and the caller kills the suspended child exactly as it did before.
    pub fn resume_process(process: *mut c_void) -> std::io::Result<()> {
        if process.is_null() {
            return Err(std::io::Error::other("the suspended process has no handle to resume"));
        }
        // SAFETY: `process` is the live process handle of the child Plinth just created (`CreateProcessW` gives it with full
        // access), and the call touches only that process' threads.
        let status = unsafe { NtResumeProcess(process as HANDLE) };
        if status < 0 {
            return Err(std::io::Error::other(format!("the suspended process could not be resumed (NTSTATUS 0x{:08x})", status as u32)));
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
    use std::sync::{Arc, Mutex};
    use super::SpawnError;
    /// The process group this job tracks. On Unix a `JobObject` is a process group: the engine (and, for a
    /// conversion, the step program) is started in its own group, `terminate` sends the group SIGKILL, and
    /// `active_processes` counts the group's members through `/proc`. A limited job puts `RLIMIT_AS` (the
    /// private-memory ceiling) and `RLIMIT_RSS` (ignored by Linux, kept for the contract) on the child in
    /// `pre_exec`, before it runs a single instruction; `limit_working_sets` then has nothing per-process
    /// to re-apply (the limit is inherited, and `unlimited_members` is empty), and a failure to set one is
    /// recorded and refuses the start. There is no working-set ceiling on Unix (the kernel does not have
    /// one); the free-RAM stop in the conversion loop covers the PC-level guard. `PR_SET_PDEATHSIG` on the
    /// child (tie it to Plinth's death) is P1.
    pub struct JobObject {
        /// The process-group leader's pid (the direct child), when one was spawned through this job.
        leader: Mutex<Option<u32>>,
        limits: Option<super::MemoryLimits>,
        failure: Arc<Mutex<Option<String>>>,
        /// For tests: the next assignment waits this long and fails.
        fail_assign: Option<std::time::Duration>,
        /// For tests: the query (and the terminate) fail for this long after the cleanup starts (see [`Self::start_failure_windows`]).
        fail_query: Option<std::time::Duration>,
        fail_terminate: Option<std::time::Duration>,
        /// When the cleanup started (the engine's root process exited). The test windows above are measured from here, so seconds spent
        /// getting the engine into its job and running cannot eat the window a test meant to see.
        fail_since: Mutex<Option<std::time::Instant>>,
    }
    impl JobObject {
        fn blank(limits: Option<super::MemoryLimits>) -> Self {
            Self {
                leader: Mutex::new(None),
                limits,
                failure: Arc::new(Mutex::new(None)),
                fail_assign: None,
                fail_query: None,
                fail_terminate: None,
                fail_since: Mutex::new(None),
            }
        }
        pub fn new() -> std::io::Result<Self> {
            Ok(Self::blank(None))
        }
        pub fn with_memory_limits(limits: super::MemoryLimits) -> std::io::Result<Self> {
            Ok(Self::blank(Some(limits)))
        }
        /// For tests: the next [`assign`](Self::assign) waits `delay` and fails.
        #[doc(hidden)]
        pub fn fail_assign_after_for_tests(&mut self, delay: std::time::Duration) {
            self.fail_assign = Some(delay);
        }
        pub fn peak_process_memory(&self) -> u64 {
            0
        }
        pub fn limit_working_sets(&self) -> Result<(), String> {
            // The rlimits were set in the child before exec and are inherited by anything it starts;
            // there is no per-process ceiling to re-read here (see the module note).
            match self.limit_failure() {
                Some(f) => Err(f),
                None => Ok(()),
            }
        }
        pub fn limit_failure(&self) -> Option<String> {
            self.failure.lock().unwrap().clone()
        }
        pub fn unlimited_members(&self) -> Vec<u32> {
            Vec::new()
        }
        /// No job object to join on Unix: the caller gives the job the child's pid (see `spawn`), and the
        /// group is what `terminate`/`active_processes` read. `process` is the raw handle/fd the caller
        /// passes; on Unix it is unused because the group leader is registered at spawn.
        pub fn assign(&self, _process: *mut c_void) -> std::io::Result<()> {
            if let Some(d) = self.fail_assign {
                std::thread::sleep(d);
                return Err(std::io::Error::other("the job assignment was made to fail for a test"));
            }
            Ok(())
        }
        pub fn spawn(&self, cmd: &mut Command, _creation_flags: u32) -> Result<Child, SpawnError> {
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                cmd.process_group(0);
                if let Some(limits) = self.limits {
                    // Applied in the child between fork and exec: a failure here fails the spawn with
                    // that error (recorded below as the job's limit failure), so a conversion that
                    // cannot be limited never runs unlimited.
                    #[allow(clippy::all)]
                    unsafe {
                        cmd.pre_exec(move || {
                            #[repr(C)]
                            struct Rlimit {
                                rlim_cur: u64,
                                rlim_max: u64,
                            }
                            unsafe extern "C" {
                                fn setrlimit(resource: i32, rlim: *const Rlimit) -> i32;
                            }
                            const RLIMIT_AS: i32 = 9;
                            const RLIMIT_RSS: i32 = 5;
                            let set = |res: i32, max: u64| -> std::io::Result<()> {
                                let rl = Rlimit { rlim_cur: max, rlim_max: max };
                                if unsafe { setrlimit(res, &rl) } != 0 {
                                    return Err(std::io::Error::last_os_error());
                                }
                                Ok(())
                            };
                            set(RLIMIT_AS, limits.private_max)?;
                            let _ = set(RLIMIT_RSS, limits.working_set_max);
                            Ok(())
                        });
                    }
                }
            }
            let child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    if self.limits.is_some() {
                        if let Ok(mut f) = self.failure.lock() {
                            if f.is_none() {
                                *f = Some(format!("the memory limit could not be put on the program before it started: {e}"));
                            }
                        }
                    }
                    return Err(SpawnError::Start(e));
                }
            };
            if let Some(mut slot) = self.leader.lock().ok() {
                *slot = Some(child.id());
            }
            Ok(child)
        }
        /// For tests: every query call fails for `age`, counted from [`Self::start_failure_windows`].
        #[doc(hidden)]
        pub fn fail_query_for_tests(&mut self, age: std::time::Duration) {
            self.fail_query = Some(age);
        }
        /// For tests: every terminate call fails for `age`, counted from [`Self::start_failure_windows`].
        #[doc(hidden)]
        pub fn fail_terminate_for_tests(&mut self, age: std::time::Duration) {
            self.fail_terminate = Some(age);
        }
        /// For tests: starts the two windows above now; the supervisor calls it when the cleanup begins (the engine's root process has
        /// exited), so a window never expires during a start that took seconds on a loaded machine.
        #[doc(hidden)]
        pub fn start_failure_windows(&self) {
            *self.fail_since.lock().unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now());
        }
        /// Whether a test window makes this call fail right now.
        fn failing(&self, window: Option<std::time::Duration>) -> bool {
            let Some(age) = window else { return false };
            match *self.fail_since.lock().unwrap_or_else(|p| p.into_inner()) {
                Some(since) => since.elapsed() < age,
                None => true,
            }
        }
        pub fn terminate(&self) -> std::io::Result<()> {
            if self.failing(self.fail_terminate) {
                return Err(std::io::Error::other("TerminateJobObject was made to fail for a test"));
            }
            #[cfg(unix)]
            if let Some(pid) = self.leader() {
                // Kill the whole group (`kill(-pgid, SIGKILL)`): the engine and everything it started.
                unsafe { libc_kill_group(pid)? };
            }
            Ok(())
        }
        pub fn pids(&self) -> Vec<u32> {
            match self.active_processes() {
                Ok(0) => Vec::new(),
                Ok(_) => self.leader().into_iter().collect(),
                Err(_) => Vec::new(),
            }
        }
        /// How many processes the group holds right now, counted through `/proc` on Linux (the leader counts
        /// itself). With no leader this is 0, which is the supervisor's "nothing is running" answer.
        pub fn active_processes(&self) -> std::io::Result<u32> {
            if self.failing(self.fail_query) {
                return Err(std::io::Error::other("QueryInformationJobObject was made to fail for a test"));
            }
            #[cfg(target_os = "linux")]
            {
                let Some(leader) = self.leader() else { return Ok(0) };
                let mut count = 0u32;
                let Ok(rd) = std::fs::read_dir("/proc") else { return Ok(0) };
                for e in rd.flatten() {
                    let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
                    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
                    // Fields after the parenthesised comm: state ppid pgrp ... (pgrp is the 5th field overall).
                    let Some(close) = stat.rfind(')') else { continue };
                    let rest: Vec<&str> = stat[close + 2..].split_whitespace().collect();
                    // rest[0]=state, rest[1]=ppid, rest[2]=pgrp
                    if rest.get(2).and_then(|s| s.parse::<u32>().ok()) == Some(leader) {
                        count += 1;
                    }
                }
                return Ok(count);
            }
            #[allow(unreachable_code)]
            Ok(0)
        }
        fn leader(&self) -> Option<u32> {
            self.leader.lock().ok().and_then(|g| *g)
        }
        /// The process-group leader's pid, recorded at spawn: the launch's claimed root pid for the
        /// runner's port-ownership proof (the child, or any member of its group, may hold the socket).
        pub fn leader_pid(&self) -> Option<u32> {
            self.leader()
        }
        /// Supervisor hook: registers the direct child's pid as the group leader. Called by the supervisor
        /// after it spawns (the child was created in its own group there).
        pub fn set_leader(&self, pid: u32) {
            if let Some(mut slot) = self.leader.lock().ok() {
                *slot = Some(pid);
            }
        }
    }
    pub fn resume_process(_process: *mut std::ffi::c_void) -> std::io::Result<()> {
        Ok(())
    }
    #[cfg(unix)]
    unsafe fn libc_kill_group(pid: u32) -> std::io::Result<()> {
        // `kill(-pid, SIGKILL)` through the libc already linked for `std` (no new dependency): declared here
        // with the C ABI the platform guarantees.
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        const SIGKILL: i32 = 9;
        let rc = unsafe { kill(-(pid as i32), SIGKILL) };
        if rc != 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() == Some(3) {
                // ESRCH: no such group (already gone) is success for a terminate.
                return Ok(());
            }
            return Err(e);
        }
        Ok(())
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
#[doc(hidden)]
pub use imp::resume_process;

/// Whether a process id is still running. Windows asks the process object (`GetExitCodeProcess`); elsewhere there is no job object and
/// the supervisor's watcher is the check, so this answers `true` and never refuses a start.
pub fn process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        // SAFETY: plain FFI calls with a pid; the handle is closed exactly once.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(h, &mut code);
            CloseHandle(h);
            ok != 0 && code == STILL_ACTIVE as u32
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        true
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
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
        job.terminate().unwrap();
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
        job.terminate().unwrap();
        let _ = child.wait();
    }

    #[test]
    fn the_conversion_limits_follow_the_ram() {
        let gib = 1u64 << 30;
        assert_eq!(MemoryLimits::for_conversion(64 * gib), MemoryLimits { working_set_max: 32 * gib, private_max: 8 * gib });
        assert_eq!(MemoryLimits::for_conversion(16 * gib).working_set_max, 8 * gib);
        assert_eq!(MemoryLimits::for_conversion(4 * gib).working_set_max, 2 * gib, "never under 2 GiB");
        assert_eq!(MemoryLimits::for_conversion(0).working_set_max, 2 * gib);
        assert_eq!(MemoryLimits::for_conversion(32 * gib).working_set_max, 16 * gib, "the old flat 8 GiB ceiling is gone");
        // a setting replaces the share of the RAM, and the floor still holds
        let set = plinth_runtime::EngineLimits { conversion_working_set_mib: Some(12288), conversion_private_mib: Some(24576), ready_timeout_secs: None };
        assert_eq!(MemoryLimits::with_settings(32 * gib, &set), MemoryLimits { working_set_max: 12 * gib, private_max: 24 * gib });
        let tiny = plinth_runtime::EngineLimits { conversion_working_set_mib: Some(100), ..Default::default() };
        assert_eq!(MemoryLimits::with_settings(32 * gib, &tiny).working_set_max, 2 * gib, "no ceiling below the floor");
        // an empty setting is Plinth's default, never 0
        assert_eq!(MemoryLimits::with_settings(32 * gib, &plinth_runtime::EngineLimits::default()), MemoryLimits::for_conversion(32 * gib));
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
        let at_once = matches!(mode.as_str(), "map_now" | "spawn_map" | "resume_marker" | "resume_threads");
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
        } else if mode == "resume_marker" {
            // the one thing the start's resume must cause: the child runs
            std::fs::write(std::env::var("PLINTH_JOB_MARKER").unwrap(), b"ran").unwrap();
        } else if mode == "resume_threads" {
            // `PLINTH_JOB_THREADS` threads suspend themselves `PLINTH_JOB_SUSPENDS` times each and report when they wake; the
            // marker file says the suspends are taken and the child may be resumed. A resume that misses a thread leaves the
            // child waiting for ever (the parent kills it and fails), so this is the test that a start leaves no thread of its
            // child suspended.
            use std::sync::atomic::{AtomicUsize, Ordering};
            use std::sync::Arc;
            let n: usize = std::env::var("PLINTH_JOB_THREADS").unwrap_or_else(|_| "4".into()).parse().unwrap();
            let once: u32 = std::env::var("PLINTH_JOB_SUSPENDS").unwrap_or_else(|_| "1".into()).parse().unwrap();
            let holding = Arc::new(AtomicUsize::new(0));
            let woke = Arc::new(AtomicUsize::new(0));
            let mut threads = Vec::new();
            for i in 0..n {
                let (holding, woke) = (holding.clone(), woke.clone());
                threads.push(std::thread::spawn(move || {
                    use windows_sys::Win32::System::Threading::{GetCurrentThread, SuspendThread};
                    // counted *before* it suspends: the marker the main thread writes after this says the suspend is at hand
                    holding.fetch_add(1, Ordering::SeqCst);
                    for _ in 0..once {
                        // SAFETY: the calling thread suspending itself, the way a process created suspended starts life
                        unsafe { SuspendThread(GetCurrentThread()) };
                    }
                    // reached only after every one of this thread's suspend counts has been lifted
                    let k = woke.fetch_add(1, Ordering::SeqCst) + 1;
                    writeln!(std::io::stdout().lock(), "thread {i} woke ({k})").unwrap();
                }));
            }
            while holding.load(Ordering::SeqCst) < n {
                std::thread::yield_now();
            }
            // everyone is at the suspend call; this is the moment from which the parent may resume
            std::thread::sleep(std::time::Duration::from_millis(300));
            std::fs::write(std::env::var("PLINTH_JOB_MARKER").unwrap(), format!("{n} {once}")).unwrap();
            for t in threads {
                t.join().unwrap();
            }
            writeln!(out.lock(), "all woke").unwrap();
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
    fn a_launcher_started_interpreter_keeps_its_ceiling() {
        // The venv `python.exe` is a launcher that starts the real interpreter as a child. That child's ceiling was seen going
        // back to the inherited soft limit milliseconds after it had been set. Needs a venv python (a launcher), named by
        // PLINTH_TEST_VENV_PYTHON; without one the test has nothing to check.
        let Some(python) = std::env::var_os("PLINTH_TEST_VENV_PYTHON") else {
            eprintln!("PLINTH_TEST_VENV_PYTHON is not set: skipped");
            return;
        };
        const MIB: u64 = 1 << 20;
        let job = JobObject::with_memory_limits(MemoryLimits { working_set_max: 1024 * MIB, private_max: 8192 * MIB }).unwrap();
        let mut cmd = Command::new(python);
        cmd.args(["-c", "import time; time.sleep(5)"]).stdin(Stdio::null()).stdout(Stdio::null());
        let mut child = job.spawn(&mut cmd, 0x0800_0000).unwrap();
        let t = Instant::now();
        let mut most_members = 0;
        let mut worst: Option<(Duration, Vec<u32>)> = None;
        // from 400 ms after the start (the watcher's first millisecond-checks are done) every member has its ceiling at every look
        while t.elapsed() < Duration::from_secs(4) {
            std::thread::sleep(Duration::from_millis(5));
            most_members = most_members.max(job.pids().len());
            let bad = job.unlimited_members();
            if t.elapsed() > Duration::from_millis(400) && !bad.is_empty() && worst.is_none() {
                worst = Some((t.elapsed(), bad));
            }
        }
        job.terminate().unwrap();
        let _ = child.wait();
        assert!(most_members >= 1);
        assert!(worst.is_none(), "a member of the job lost its ceiling: {worst:?}");
        assert_eq!(job.limit_failure(), None);
    }

    #[test]
    fn a_step_that_asks_for_more_private_memory_than_the_limit_is_refused() {
        const MIB: u64 = 1 << 20;
        let job = JobObject::with_memory_limits(MemoryLimits { working_set_max: 256 * MIB, private_max: 512 * MIB }).unwrap();
        assert!(run_child(&job, "alloc", None).contains("reserve_ok=false"));
        assert!(JobObject::new().map(|j| run_child(&j, "alloc", None)).unwrap().contains("reserve_ok=true"));
    }

    // ---- the start's resume: which threads it reaches, and what it costs ---------------------------------------------

    /// How a start creates its program: suspended, so its job and its limits are in force before the first instruction.
    const CREATE_SUSPENDED: u32 = 0x0000_0004;

    /// The child of the tests below: this test binary in a `PLINTH_JOB_CHILD` mode, stdin closed and stdout piped.
    fn resume_child(mode: &str) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "job::tests::the_job_child", "--nocapture", "--test-threads=1"])
            .env("PLINTH_JOB_CHILD", mode)
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        cmd
    }

    /// Waits for the child to end, and fails the test (killing it first) instead of hanging when it never does: a child whose
    /// thread was never resumed waits for ever.
    fn wait_for_exit(child: &mut std::process::Child, limit: Duration, what: &str) -> std::process::ExitStatus {
        let t = Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if t.elapsed() > limit {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{what}: the child did not end within {limit:?} - one of its threads was never resumed");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits for the file the child writes once its threads are suspended and it may be resumed.
    fn wait_for_file(child: &mut std::process::Child, path: &std::path::Path, limit: Duration) {
        let t = Instant::now();
        while !path.is_file() {
            if t.elapsed() > limit {
                let _ = child.kill();
                let _ = child.wait();
                panic!("the child never got its threads suspended: {} is missing", path.display());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The start's resume reaches its own child and nothing else: a second process created suspended stays suspended (and a
    /// process that is never resumed never runs), and each of the two runs only when it is resumed itself.
    #[test]
    fn a_start_resume_runs_only_its_own_child() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.txt");
        let second = dir.path().join("second.txt");
        let mut cmd_a = resume_child("resume_marker");
        cmd_a.env("PLINTH_JOB_MARKER", &first).creation_flags(CREATE_SUSPENDED);
        let mut a = cmd_a.spawn().unwrap();
        let mut cmd_b = resume_child("resume_marker");
        cmd_b.env("PLINTH_JOB_MARKER", &second).creation_flags(CREATE_SUSPENDED);
        let mut b = cmd_b.spawn().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(!first.exists() && !second.exists(), "a child created suspended ran before any resume");
        resume_process(a.as_raw_handle()).unwrap();
        let status = wait_for_exit(&mut a, Duration::from_secs(10), "the resumed child");
        assert!(status.success(), "the resumed child failed: {status:?}");
        assert!(first.is_file(), "the resumed child did not run");
        std::thread::sleep(Duration::from_millis(500));
        assert!(!second.exists(), "resuming one process ran another one");
        assert!(b.try_wait().unwrap().is_none(), "the process that was not resumed ended");
        resume_process(b.as_raw_handle()).unwrap();
        assert!(wait_for_exit(&mut b, Duration::from_secs(10), "the other child").success());
        assert!(second.is_file(), "the second child did not run when it was resumed itself");
    }

    /// Every thread of the child is resumed: the threads that suspend themselves all run again after one resume of their own
    /// process, so a start leaves no thread of its child suspended.
    #[test]
    fn a_start_resume_wakes_every_thread_of_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready.txt");
        let mut cmd = resume_child("resume_threads");
        cmd.env("PLINTH_JOB_MARKER", &ready).env("PLINTH_JOB_THREADS", "4");
        let mut child = cmd.spawn().unwrap();
        wait_for_file(&mut child, &ready, Duration::from_secs(10));
        assert_eq!(std::fs::read_to_string(&ready).unwrap(), "4 1", "the child did not suspend all four of its threads");
        resume_process(child.as_raw_handle()).unwrap();
        assert!(wait_for_exit(&mut child, Duration::from_secs(10), "the child with four suspended threads").success());
        let out = child.wait_with_output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        for i in 0..4 {
            assert!(text.contains(&format!("thread {i} woke")), "a thread of the child was not resumed: {text:?}");
        }
        assert!(text.contains("all woke"), "{text:?}");
    }

    /// One resume lifts one suspend count per thread, exactly as the old per-thread `ResumeThread` did: a thread that suspended
    /// itself twice is still held after the first resume, and runs after the second.
    #[test]
    fn a_start_resume_lifts_one_suspend_per_thread() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready.txt");
        let mut cmd = resume_child("resume_threads");
        cmd.env("PLINTH_JOB_MARKER", &ready).env("PLINTH_JOB_THREADS", "1").env("PLINTH_JOB_SUSPENDS", "2");
        let mut child = cmd.spawn().unwrap();
        wait_for_file(&mut child, &ready, Duration::from_secs(10));
        assert_eq!(std::fs::read_to_string(&ready).unwrap(), "1 2");
        resume_process(child.as_raw_handle()).unwrap();
        std::thread::sleep(Duration::from_millis(700));
        assert!(child.try_wait().unwrap().is_none(), "one resume lifted both of a thread's suspend counts");
        resume_process(child.as_raw_handle()).unwrap();
        assert!(wait_for_exit(&mut child, Duration::from_secs(10), "the thread with two suspend counts").success());
        let text = String::from_utf8_lossy(&child.wait_with_output().unwrap().stdout).into_owned();
        assert!(text.contains("all woke"), "{text:?}");
    }

    /// The start's resume must not walk the machine's threads: with thousands of threads held beside it, resuming one suspended
    /// child stays far under a millisecond. The many-thread environment is built here (`PLINTH_RESUME_TEST_THREADS`, default
    /// 4000 extra threads) so the check does not depend on how busy the machine happens to be: the old machine-wide snapshot cost
    /// about 6-13 µs per system thread (70-92 ms at 11 000 threads, 430-500 ms at 41 000, `docs/evidence/resume-cost/`), so
    /// walking 4000 threads beside the machine's own far exceeds the limit below, while the scoped resume is one ntdll call
    /// (4-30 µs).
    #[test]
    fn a_start_resume_does_not_walk_every_thread_of_the_machine() {
        let extra: usize = std::env::var("PLINTH_RESUME_TEST_THREADS").ok().and_then(|v| v.parse().ok()).unwrap_or(4000);
        let held = hold_threads(extra);
        let mut times = Vec::new();
        for _ in 0..5 {
            let mut child =
                Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).creation_flags(CREATE_SUSPENDED).spawn().unwrap();
            let t = Instant::now();
            resume_process(child.as_raw_handle()).unwrap();
            times.push(t.elapsed());
            let _ = child.kill();
            let _ = child.wait();
        }
        // counted before the extra threads are let go: this is the machine the resume had to face
        let machine_threads = system_threads();
        drop(held);
        times.sort();
        let median = times[times.len() / 2];
        eprintln!("resume of a suspended child: median {median:?}, runs {times:?}, {machine_threads} system threads ({extra} held by this test)");
        assert!(median < Duration::from_millis(15), "the start's resume walked the machine's threads: median {median:?} over {times:?}");
    }

    /// `n` threads that stay parked while the returned value lives: the many-thread machine the resume must not care about.
    /// Dropping it lets them end and joins them.
    struct HeldThreads {
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        threads: Vec<std::thread::JoinHandle<()>>,
    }

    impl Drop for HeldThreads {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            for t in self.threads.drain(..) {
                t.thread().unpark();
                let _ = t.join();
            }
        }
    }

    fn hold_threads(n: usize) -> HeldThreads {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut threads = Vec::new();
        for i in 0..n {
            let stop = stop.clone();
            // a small stack: this is a thread count, not work
            match std::thread::Builder::new().stack_size(64 * 1024).spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::park();
                }
            }) {
                Ok(t) => threads.push(t),
                Err(e) => {
                    eprintln!("only {i} of {n} extra threads could be started: {e}");
                    break;
                }
            }
        }
        HeldThreads { stop, threads }
    }

    /// How many threads the machine has right now, for the measurement line above. The snapshot this test exists to get out of
    /// a start is fine here: a test may spend milliseconds on it, a start may not.
    fn system_threads() -> usize {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32};
        // SAFETY: plain FFI calls; the snapshot handle is closed here
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap.is_null() || snap == INVALID_HANDLE_VALUE {
                return 0;
            }
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            let mut n = 0;
            let mut more = Thread32First(snap, &mut entry) != 0;
            while more {
                n += 1;
                more = Thread32Next(snap, &mut entry) != 0;
            }
            CloseHandle(snap);
            n
        }
    }
}
