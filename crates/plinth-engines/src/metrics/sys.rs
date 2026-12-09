//! Memory and process numbers: plain operating-system calls on Windows, `/proc` on Linux, no child
//! process and no WMI, a few microseconds per call. On macOS `ram`/`proc` answer nothing for P0
//! (the `sysctl`/`vm_stat` metrics probe is P1).

use std::collections::HashMap;
use std::time::Instant;

use super::types::{ProcSample, RamSample};

/// Used and total physical memory.
pub fn ram() -> Option<RamSample> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: the struct is zeroed and dwLength is set as the API requires.
        unsafe {
            let mut m: MEMORYSTATUSEX = std::mem::zeroed();
            m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut m) == 0 {
                return None;
            }
            Some(RamSample { total_bytes: m.ullTotalPhys, used_bytes: m.ullTotalPhys.saturating_sub(m.ullAvailPhys) })
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Linux: `/proc/meminfo` (MemTotal / MemAvailable), the same figures `free` reports.
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        let (mut total_kib, mut avail_kib) = (0u64, 0u64);
        for line in text.lines() {
            let mut parts = line.split_whitespace();
            match (parts.next(), parts.next()) {
                (Some("MemTotal:"), Some(v)) => total_kib = v.parse().unwrap_or(0),
                (Some("MemAvailable:"), Some(v)) => avail_kib = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        (total_kib > 0).then(|| RamSample { total_bytes: total_kib * 1024, used_bytes: (total_kib.saturating_sub(avail_kib)) * 1024 })
    }
    #[cfg(target_os = "macos")]
    {
        None
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}
/// This PC's current offset from UTC in minutes (480 in China), daylight saving included. 0 when it
/// cannot be read. Queries use it so that day buckets start at local midnight.
pub fn local_utc_offset_minutes() -> i32 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
        // SAFETY: the structure is plain data that the call fills in.
        unsafe {
            let mut tz: TIME_ZONE_INFORMATION = std::mem::zeroed();
            let id = GetTimeZoneInformation(&mut tz);
            let bias = match id {
                1 => tz.Bias + tz.StandardBias,
                2 => tz.Bias + tz.DaylightBias,
                0 => tz.Bias,
                _ => return 0,
            };
            -bias
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Linux: `tm_gmtoff` from libc's `localtime_r` (seconds east of UTC), daylight saving included.
        #[cfg(target_os = "linux")]
        {
            #[repr(C)]
            struct Tm {
                tm_sec: i32,
                tm_min: i32,
                tm_hour: i32,
                tm_mday: i32,
                tm_mon: i32,
                tm_year: i32,
                tm_wday: i32,
                tm_yday: i32,
                tm_isdst: i32,
                tm_gmtoff: i64,
                tm_zone: *const u8,
            }
            unsafe extern "C" {
                fn time(t: *mut i64) -> i64;
                fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
            }
            let mut tm: Tm = unsafe { std::mem::zeroed() };
            let mut now: i64 = 0;
            unsafe { time(&mut now) };
            let p = unsafe { localtime_r(&now, &mut tm) };
            if p.is_null() { return 0; }
            (tm.tm_gmtoff / 60) as i32
        }
        #[cfg(not(target_os = "linux"))]
        {
            0
        }
    }
    #[cfg(target_os = "macos")]
    {
        0
    }
    #[cfg(not(any(windows, unix)))]
    {
        0
    }
}

pub fn logical_cpus() -> u32 {
    std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1)
}

/// CPU time the calling thread has used so far, in 100 ns units (0 where it cannot be read).
pub fn thread_cpu_100ns() -> u64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
        // SAFETY: the pseudo handle of the current thread needs no closing.
        unsafe {
            let (mut c, mut e, mut k, mut u): (FILETIME, FILETIME, FILETIME, FILETIME) = std::mem::zeroed();
            if GetThreadTimes(GetCurrentThread(), &mut c, &mut e, &mut k, &mut u) == 0 {
                return 0;
            }
            let ft = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
            ft(k) + ft(u)
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Linux: `clock_gettime(CLOCK_THREAD_CPUTIME_ID)` in 100 ns units.
        #[cfg(target_os = "linux")]
        {
            #[repr(C)]
            struct Timespec {
                tv_sec: i64,
                tv_nsec: i64,
            }
            unsafe extern "C" {
                fn clock_gettime(clk: i32, ts: *mut Timespec) -> i32;
            }
            const CLOCK_THREAD_CPUTIME_ID: i32 = 3;
            let mut ts = Timespec { tv_sec: 0, tv_nsec: 0 };
            let rc = unsafe { clock_gettime(CLOCK_THREAD_CPUTIME_ID, &mut ts) };
            if rc != 0 { return 0; }
            (ts.tv_sec as u64) * 10_000_000 + (ts.tv_nsec as u64) / 100
        }
        #[cfg(not(target_os = "linux"))]
        {
            0
        }
    }
    #[cfg(target_os = "macos")]
    {
        0
    }
    #[cfg(not(any(windows, unix)))]
    {
        0
    }
}
#[cfg(windows)]
mod win {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    fn ft(f: FILETIME) -> u64 {
        (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
    }

    /// (working set bytes, kernel + user time in 100 ns units)
    pub fn read(pid: u32) -> Option<(u64, u64)> {
        // SAFETY: plain FFI; the handle is closed before returning, the pseudo handle is not.
        unsafe {
            let own = pid == std::process::id();
            let h: HANDLE = if own { GetCurrentProcess() } else { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if h.is_null() {
                return None;
            }
            let mut mem: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            mem.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            let (mut c, mut e, mut k, mut u): (FILETIME, FILETIME, FILETIME, FILETIME) = std::mem::zeroed();
            let ok = K32GetProcessMemoryInfo(h, &mut mem, mem.cb) != 0 && GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
            if !own {
                CloseHandle(h);
            }
            ok.then(|| (mem.WorkingSetSize as u64, ft(k) + ft(u)))
        }
    }
}

#[cfg(target_os = "linux")]
mod win {
    /// (resident bytes, kernel + user time in 100 ns units) from `/proc/<pid>/stat` and `/proc/<pid>/statm`.
    pub fn read(pid: u32) -> Option<(u64, u64)> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let close = stat.rfind(')')?;
        let rest: Vec<&str> = stat[close + 2..].split_whitespace().collect();
        // Fields after the parenthesised comm: state(3) ppid(4) pgrp(5) session(6) tty_nr(7) tpgid(8)
        // flags(9) minflt(10) cminflt(11) majflt(12) cmajflt(13) utime(14) stime(15) — so rest[11]/rest[12].
        let utime: u64 = rest.get(11).and_then(|s| s.parse().ok())?;
        let stime: u64 = rest.get(12).and_then(|s| s.parse().ok())?;
        let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
        let resident_pages: u64 = statm.split_whitespace().nth(1).and_then(|s| s.parse().ok())?;
        let page = page_size();
        Some((resident_pages * page, (utime + stime) * ticks_to_100ns()))
    }
    fn page_size() -> u64 {
        static P: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        *P.get_or_init(|| unsafe {
            unsafe extern "C" {
                fn sysconf(name: i32) -> i64;
            }
            const SC_PAGESIZE: i32 = 30;
            let v = unsafe { sysconf(SC_PAGESIZE) };
            if v > 0 { v as u64 } else { 4096 }
        })
    }
    fn ticks_to_100ns() -> u64 {
        static T: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        *T.get_or_init(|| unsafe {
            unsafe extern "C" {
                fn sysconf(name: i32) -> i64;
            }
            const SC_CLK_TCK: i32 = 2;
            let hz = unsafe { sysconf(SC_CLK_TCK) };
            if hz > 0 { 10_000_000u64 / hz as u64 } else { 10_000 }
        })
    }
}

#[cfg(all(not(windows), not(target_os = "linux")))]
mod win {
    pub fn read(_pid: u32) -> Option<(u64, u64)> {
        None
    }
}

/// Resident memory and CPU share of a group of processes. Keeps the previous CPU times, so the
/// first call after a pid appears reports 0 % and the following ones the real share.
pub struct ProcMeter {
    prev: HashMap<u32, u64>,
    last: Option<Instant>,
    cpus: f64,
}

impl Default for ProcMeter {
    fn default() -> Self {
        Self { prev: HashMap::new(), last: None, cpus: logical_cpus() as f64 }
    }
}

impl ProcMeter {
    /// `pids` is the whole group; the first one is reported as `pid`.
    pub fn sample(&mut self, pids: &[u32]) -> Option<ProcSample> {
        let now = Instant::now();
        let wall = self.last.map(|t| now.duration_since(t).as_secs_f64());
        self.last = Some(now);
        let mut rss = 0u64;
        let mut cpu_100ns = 0u64;
        let mut seen = HashMap::new();
        let mut count = 0u32;
        for &pid in pids {
            let Some((ws, t)) = win::read(pid) else { continue };
            count += 1;
            rss += ws;
            if let Some(&p) = self.prev.get(&pid) {
                cpu_100ns += t.saturating_sub(p);
            }
            seen.insert(pid, t);
        }
        self.prev = seen;
        if count == 0 {
            return None;
        }
        let pct = match wall {
            Some(w) if w > 0.0 => (cpu_100ns as f64 / 1e7) / (w * self.cpus) * 100.0,
            _ => 0.0,
        };
        Some(ProcSample { pid: pids[0], process_count: count, rss_bytes: rss, cpu_percent: pct as f32 })
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn own_process_and_ram_are_readable() {
        let r = ram().unwrap();
        assert!(r.total_bytes > 1 << 30 && r.used_bytes > 0 && r.used_bytes <= r.total_bytes);
        let mut m = ProcMeter::default();
        let pid = std::process::id();
        let a = m.sample(&[pid]).unwrap();
        assert_eq!(a.pid, pid);
        assert!(a.rss_bytes > 1 << 20);
        // burn a little CPU, the second sample must show some. On Linux the CPU times are clock ticks
        // (10 ms at 100 Hz), so a 150 ms spin can round to no tick at all on a fast runner; burn longer
        // there until a tick has certainly passed (the Windows read is fine-grained and needs no wait).
        let t = Instant::now();
        let mut x = 0u64;
        let burn_ms = 150;
        while t.elapsed().as_millis() < burn_ms {
            x = x.wrapping_add(1);
        }
        #[cfg(target_os = "linux")]
        {
            let t2 = Instant::now();
            while t2.elapsed().as_millis() < 300 {
                x = x.wrapping_add(1);
            }
        }
        std::hint::black_box(x);
        let b = m.sample(&[pid]).unwrap();
        assert!(b.cpu_percent > 0.0, "{b:?}");
        assert!(m.sample(&[u32::MAX - 3]).is_none());
    }
}
