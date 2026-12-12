//! One Plinth per profile: a second start hands its launch to the first and leaves (issue #179).
//!
//! With "close to tray" on (the default) the window's X only hides it: the app stays, the unified gateway keeps
//! 127.0.0.1:17870 and a loaded model keeps running. Double-clicking the shortcut then started a *second* desktop process,
//! which found the port taken by the first one (the one in the tray) and answered with "port 17870 is already used by another
//! program" instead of simply coming back to the window that was there all along.
//!
//! Now every start asks for its profile's single-instance lock first. "Profile" is the data folder
//! (`plinth_runtime::settings::data_dir`: `%APPDATA%\Plinth` on Windows, `~/.local/share/Plinth` on Linux, or
//! `PLINTH_DATA_DIR`): `settings.json`, the gateway port and the library all belong to it, so two Plinths on one folder are
//! never right, and two on different folders are two independent installations. A second start on the same profile touches
//! nothing — no settings read, no first-start migration, no credential-store entry, no webview, no engine, no gateway. It
//! asks the first process to bring its window up (out of the tray, unminimized, focused) and exits 0.
//!
//! **Windows (0.1.8).** The lock is a named mutex and the activation channel is a hidden window that the second start sends
//! `WM_COPYDATA` to; before it does, Windows' foreground right is handed to the first process (`AllowSetForegroundWindow`),
//! and the message is sent with `SendMessageW`, so it arrives before the second process is gone: the window is up when the
//! launch returns. Both are named in the *session* namespace (no `Global\` prefix), like every other per-user object of this
//! app, so another Windows user — or another RDP session — logs in to their own Plinth instead of finding "already running"
//! for a window they cannot see. Windows releases the lock when the process ends, however it ends, so a crash never leaves a
//! stale lock behind.
//!
//! **Linux (0.1.9).** A Unix session has no named object to ask for, so the lock is a file with `flock` (the platform lock
//! `plinth_runtime::filelock` uses) and the activation channel is a local Unix socket next to it:
//!
//! * The lock file and the socket live in the session's own runtime folder: `XDG_RUNTIME_DIR` when it names a folder this
//!   user owns, else `/tmp/plinth-<uid>`, created (or made) 0700 and owned by this user, so no other user can read, replace
//!   or connect to either. A lock file that is newly created is 0600. The lock file is named after the profile like the
//!   Windows mutex is (see [`lock_name`]), so profiles do not see each other.
//! * The kernel releases `flock` when the holder's process ends, however it ends, so a crash leaves the *file* behind but
//!   not the lock. A start that takes the lock rewrites the pid in the file — the pid a second start names in its message —
//!   and removes the previous socket file before it binds its own, because a socket file of a dead process would answer every
//!   later knock with `ECONNREFUSED`. Neither file is ever removed *while another process holds the lock*: a second start
//!   only opens and tries the lock, and leaves both exactly where they are.
//! * A second start connects to the socket, sends `raise`, and the owner runs the wake registered in `setup` (show,
//!   unminimize, focus — the same closure as Windows) and answers `raised`; only then does the second start exit 0. It waits
//!   up to two seconds for the owner to bind its socket, because a second launch can race the first one's own start-up.
//! * If activation cannot be delivered (the socket is gone, the owner is too busy to answer), the second start still exits
//!   0, prints which pid holds the profile, and starts no gateway: the port can only stay bound by the first process. A
//!   start that cannot even create a private runtime folder, or cannot take its lock, says so and carries on as the first
//!   one — Plinth not starting at all is worse than the port error this file removes, which is the same call Windows makes
//!   when `CreateMutexW` fails.
//! * Linux toolkit limits, unchanged by this file: the window manager may refuse a focus/raise request from a program the
//!   person did not just click (Wayland gives a client no way to raise itself), so a second launch can leave the first
//!   window merely above the others or flashing in the taskbar; and the `raised` answer means "the window was asked for",
//!   not "it is painted", since the wake runs on the listener thread and Tauri posts the window work to the event loop.
//!
//! ## Why not `tauri-plugin-single-instance`
//!
//! The plugin is the first suggestion in issue #179, and the Windows half below is its design (a named mutex, a hidden
//! window, `WM_COPYDATA`). Two things ruled it out for this app:
//!
//! * **The lock has to be per profile, not per app.** The plugin names its mutex after the app identifier alone, so every
//!   Plinth on the PC shares it. That would break the app's own tools: everything under `tools/` starts the app against a
//!   throw-away profile (`PLINTH_DATA_DIR` in `tools/drive.mjs`), often while the owner's own Plinth is running in the tray.
//!   Under the plugin such a start would be a "second instance": it would exit and raise the owner's window instead of
//!   starting its own, and the proof that follows could not attach to it. A second data folder is also a legitimate thing to
//!   run side by side (its own port, its own library), and the plugin cannot express that.
//! * **Too late.** The plugin checks in its own `setup`, which Tauri runs inside `Builder::build()` — after `real::run` has
//!   already built the app state (`build_app`): read and possibly rewritten `settings.json`, run the 0.3 migration, created
//!   the Hugging Face token and the management key in the credential store, loaded the hub catalog. A process that is about to
//!   exit should do none of that.
//!
//! So the lock is taken in `real::run` before `build_app`, and its name is made from the profile folder. What is unit-tested
//! here is the part with rules in it (the name, and `First`/`Second` with the knock that raises the first window, on the
//! Windows mutex and on the Linux file and socket); the raise itself needs two real processes — `tools/proof-179-single-instance.mjs`
//! on Windows, `tools/proof-179-single-instance-linux.sh` (two launches of the app, `ss`, `pgrep`, and a `kill -9`) or
//! `cargo test -p plinth-desktop --test single_instance_linux` (two real processes, a crash, and port 17870) on Linux.
//!
//! Two launches that are not a window launch are untouched: the native-step helper (`main` exits before `run`, see
//! `plinth_engines::native_step`) and the uninstaller's `--remove-cli-path` (handled first in `real::run`). The demo build
//! (`mock-backend`, the UI walkthrough scripts) has no lock at all: what those start is a throw-away profile by definition.
//!
//! There is no `--force`: a second launch of one profile is a second launch of one window (the app's only answer to a stuck
//! one is to quit the first from its tray, which also releases the lock), and an escape hatch would be one more way to put
//! two gateways on 17870.

use std::path::Path;

#[cfg(any(windows, target_os = "linux"))]
use std::sync::{Arc, Mutex, OnceLock};

/// What a start found.
#[must_use]
pub enum Start {
    /// Nothing else held this profile: this process is the one Plinth, and keeps the lock for as long as it runs.
    First(Guard),
    /// Another Plinth held the profile and was asked to come to the front. This process has nothing left to do.
    Second,
}

impl Start {
    /// True when another Plinth already runs for this profile (the caller then exits without starting anything).
    pub fn is_second(&self) -> bool {
        matches!(self, Start::Second)
    }
}

/// A profile's single-instance lock, held from the start until the process ends.
///
/// Dropping it frees the profile for the next start. That happens on the way out of `real::run`, and both platforms also
/// release the lock when a process dies (Windows closes the mutex, the Linux kernel drops the `flock`), so a crash needs no
/// sweep either.
pub struct Guard {
    // Held only for its `Drop` (and for keeping the mutex and window, or the lock file and socket, open), which is the whole
    // of what the field does: nothing reads it.
    #[cfg(windows)]
    #[allow(dead_code)]
    held: Option<windows_impl::Held>,
    #[cfg(target_os = "linux")]
    #[allow(dead_code)]
    held: Option<linux_impl::Held>,
    #[cfg(not(any(windows, target_os = "linux")))]
    _no_lock: (),
}

/// Takes this profile's lock, or asks the Plinth that holds it to come to the front.
///
/// `profile` is the data folder. It is created here if it does not exist yet: the lock name is made from the folder's
/// canonical path, so both starts have to see the same folder to arrive at the same name.
pub fn start(profile: &Path) -> Start {
    let _ = std::fs::create_dir_all(profile);
    #[cfg(windows)]
    {
        windows_impl::start(profile, &windows_impl::Told)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::start(profile, &linux_impl::Told)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Start::First(Guard { _no_lock: () })
    }
}

/// Registers what a second start should do here: bring this instance's window to the front.
///
/// Called once, in `setup`, when the window exists. A knock that arrives before this call is remembered and answered here
/// (`MISSED`), so a second launch that races the first one's start-up still gets its window.
pub fn watch(wake: impl Fn() + Send + Sync + 'static) {
    #[cfg(any(windows, target_os = "linux"))]
    set_wake(wake);
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = wake;
}

/// Brings a window the OS may not think much of to the front: out of the taskbar's minimised state, above the other windows,
/// with the keyboard focus.
///
/// This asks Windows, not this app: the window flags tauri keeps are what the app last *set*, and a window brought back from
/// the tray, or restored from outside the app (taskbar, Win+D), can disagree with them — which is the state issue #179 is
/// about. The right to take the foreground comes from the second process (`AllowSetForegroundWindow`, see `Told::knock`), so
/// the call is allowed here.
///
/// On Linux there is no second half of this to do from here: `show_window_rt` already calls tauri's `show`, `unminimize` and
/// `set_focus`, which is all a GTK/X11 window can ask for (the window manager decides), and Wayland has no protocol at all
/// for a client to raise itself. The knock still runs that closure, so this is a no-op there by design.
pub fn raise<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE};
        let Ok(hwnd) = w.hwnd() else { return };
        // SAFETY: the handle comes from this window, and the calls only read or set its shown/focus state (a stale handle
        // answers false instead of doing anything).
        unsafe {
            let h = hwnd.0 as usize as _;
            if IsIconic(h) != 0 {
                ShowWindow(h, SW_RESTORE);
            }
            if GetForegroundWindow() != h {
                SetForegroundWindow(h);
            }
        }
    }
    #[cfg(not(windows))]
    let _ = w;
}

/// The name of a profile's lock: the app identifier and 32 hex characters of the folder's hash.
///
/// On Windows it has to be one Win32 object name — no `\` (Windows reads that as a namespace prefix), short enough for the
/// 260-character limit, and identical for two spellings of one folder. The folder path itself is a poor fit: it is long, it
/// can hold any character a directory name can, and it would put a user name into a name every program in the session can see.
/// The hash is of [`profile_text`], so it is the canonical folder that counts. On Linux the same string is the stem of the
/// lock file and of the socket (`<name>.lock`, `<name>.sock`), for the same reasons: one short, path-free, profile-specific
/// name that two spellings of one folder agree on.
pub fn lock_name(profile: &Path) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(profile_text(profile).as_bytes());
    let mut name = String::with_capacity(48);
    name.push_str(crate::app_id::IDENTIFIER);
    name.push_str("-instance-");
    for b in &digest[..16] {
        name.push_str(&format!("{b:02x}"));
    }
    name
}

/// What [`lock_name`] hashes: the folder's canonical path.
///
/// Windows does not tell `C:\Users\Ada\AppData\Roaming\Plinth` from `c:\users\ada\appdata\roaming\plinth`, nor a folder from the
/// same folder written with a `.` or a trailing separator, so no two of those may produce two locks; the text is lower-cased
/// there for the same reason. Unix paths are case-sensitive, so they are not (two folders that differ in case are two
/// profiles, as the filesystem says). `canonicalize` is what resolves the rest (a `.`, a trailing separator, a symbolic
/// link), which is why `start` creates the folder first. A folder that cannot even be created keeps the path as it was
/// written: two Plinths then differ only in an environment that is broken anyway.
pub fn profile_text(profile: &Path) -> String {
    let canonical = std::fs::canonicalize(profile).unwrap_or_else(|_| profile.to_path_buf());
    let text = canonical.to_string_lossy().into_owned();
    #[cfg(windows)]
    {
        text.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        text
    }
}

/// What the first process does when it is knocked on: raise the app's own window.
///
/// A plain `Fn` and not an `AppHandle`: this module knows nothing about the window, the app state or the log, and `real::run`
/// hands over a closure that does (and writes a log line, which is how the owner can see that a second start was folded into
/// this one). One slot for both platforms: a process is one Plinth on one profile, and a second knock replaces the closure
/// rather than adding a second one.
#[cfg(any(windows, target_os = "linux"))]
fn wake_slot() -> &'static Mutex<Option<Arc<dyn Fn() + Send + Sync>>> {
    static WAKE: OnceLock<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> = OnceLock::new();
    WAKE.get_or_init(|| Mutex::new(None))
}

/// A knock arrived before [`set_wake`]: the wake it asked for is still owed.
#[cfg(any(windows, target_os = "linux"))]
static MISSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(any(windows, target_os = "linux"))]
fn set_wake(wake: impl Fn() + Send + Sync + 'static) {
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
    *wake_slot().lock().unwrap() = Some(wake.clone());
    // A second start that knocked while this one was still building its window (the lock and the window come first, the app
    // handle a second later) is answered now, instead of leaving that launch with nothing on screen.
    if MISSED.swap(false, std::sync::atomic::Ordering::SeqCst) {
        wake();
    }
}

/// Runs the registered wake, on whichever thread the knock arrived on.
///
/// True when it ran, false when no wake was registered yet (the knock is then owed, see [`set_wake`]). On Windows this runs
/// inside `wndproc`, i.e. on the main thread in the message loop, which is why the sender's `SendMessageW` returns only once
/// the window has been raised. On Linux it runs on the listener thread, and tauri posts the window work to the event loop.
#[cfg(any(windows, target_os = "linux"))]
fn wake() -> bool {
    // Cloned out of the slot so nothing holds that lock while the window is raised (which emits an event to the webview).
    let wake = wake_slot().lock().unwrap().clone();
    match wake {
        Some(wake) => {
            wake();
            true
        }
        None => {
            MISSED.store(true, std::sync::atomic::Ordering::SeqCst);
            false
        }
    }
}

/// The Windows half: the mutex, the hidden window a second start knocks on, and the hand-over.
#[cfg(windows)]
mod windows_impl {
    use super::{lock_name, wake, Guard, Start};
    use std::path::Path;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, WPARAM},
        System::{DataExchange::COPYDATASTRUCT, Threading::CreateMutexW},
        UI::WindowsAndMessaging::{
            AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowW, GetWindowThreadProcessId,
            RegisterClassExW, SendMessageW, WM_COPYDATA, WNDCLASSEXW, WS_EX_TOOLWINDOW,
        },
    };

    /// `WM_COPYDATA`'s `dwData`: "PLNT". Anything else sent to the window goes to `DefWindowProcW`.
    const MAGIC: usize = 0x504C_4E54;
    /// How long a second start waits for the first one's window. A start that races the first one's own start-up finds no
    /// window yet, and leaving the person with nothing on screen is the bug this file is about.
    const RETRIES: usize = 40;
    const STEP: std::time::Duration = std::time::Duration::from_millis(50);

    /// A null-terminated UTF-16 string, as every `...W` call wants it. Windows copies the strings it is given (a class name, a
    /// window name), so this only has to live for the call.
    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// The mutex `name`, and whether another process already had it.
    ///
    /// `None` when Windows would not give us one: an unusual environment, and then this start is simply the first, because
    /// Plinth not starting at all is worse than the port error this file removes.
    fn take_mutex(name: &str) -> Option<(HANDLE, bool)> {
        let name = wide(name);
        // Never owned: this mutex is an existence token, not a lock anybody waits on, so no thread has to hold it.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return None;
        }
        // SAFETY: read straight after the call that sets it.
        Some((handle, unsafe { GetLastError() } == ERROR_ALREADY_EXISTS))
    }

    /// The hidden window a second start sends its `WM_COPYDATA` to. A top-level window on purpose: `FindWindowW` does not see
    /// a message-only one, and nothing else about it is visible (no `WS_VISIBLE`, no taskbar button, no alt-tab entry).
    fn create_window(class: &[u16], title: &[u16]) -> Option<HWND> {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: std::ptr::null_mut(),
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        // SAFETY: both strings are null-terminated and outlive the calls; the class uses no resource of an instance, and the
        // window is never shown, so the null icon, cursor and brush are never read.
        unsafe {
            if RegisterClassExW(&wc) == 0 {
                return None;
            }
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            if hwnd.is_null() {
                None
            } else {
                Some(hwnd)
            }
        }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if msg == WM_COPYDATA {
            let data = lparam as *const COPYDATASTRUCT;
            if !data.is_null() && (*data).dwData == MAGIC {
                wake();
                return 1; // taken: the second process sees a handled message
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    /// The hand-over to the Plinth that holds the profile, behind a trait so a test can watch it instead of sending it (a test
    /// process has no message loop, and a real `SendMessageW` to its own window would wait forever).
    pub(super) trait HandOver {
        /// True when the first process was told.
        fn knock(&self, class: &[u16], title: &[u16]) -> bool;
    }

    /// The real hand-over: find the first instance's window, give its process the right to take the foreground, and send it the
    /// message that raises the window.
    pub(super) struct Told;

    impl HandOver for Told {
        fn knock(&self, class: &[u16], title: &[u16]) -> bool {
            let mut hwnd = std::ptr::null_mut();
            for attempt in 0..RETRIES {
                if attempt > 0 {
                    std::thread::sleep(STEP);
                }
                // SAFETY: both strings are null-terminated and outlive the call.
                hwnd = unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) };
                if !hwnd.is_null() {
                    break;
                }
            }
            if hwnd.is_null() {
                return false;
            }
            let data = COPYDATASTRUCT { dwData: MAGIC, cbData: 0, lpData: std::ptr::null_mut() };
            // SAFETY: `hwnd` is the window found above and `data` outlives the synchronous send. The message carries no data
            // (`cbData` is 0) and the receiver reads only `dwData`, so a process that guessed this window's name learns
            // nothing from it. `WM_COPYDATA` is also the one message Windows lets a lower-integrity process through with.
            unsafe {
                // Windows gives the foreground right to the process the person just started; the first one may only take it
                // because it is handed over here. Without this the raise can be refused and the window only flashes in the
                // taskbar.
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, &mut pid);
                if pid != 0 {
                    AllowSetForegroundWindow(pid);
                }
                SendMessageW(hwnd, WM_COPYDATA, 0, &data as *const _ as isize);
            }
            true
        }
    }

    /// What keeps the profile locked: the mutex (held until the process ends) and the window a second start knocks on.
    pub(super) struct Held {
        mutex: HANDLE,
        window: HWND,
    }

    impl Drop for Held {
        fn drop(&mut self) {
            // SAFETY: both handles belong to this process and are closed once. The window belongs to the main thread, which is
            // where the event loop — and so this drop — runs.
            unsafe {
                if !self.window.is_null() {
                    DestroyWindow(self.window);
                }
                CloseHandle(self.mutex);
            }
        }
    }

    pub(super) fn start(profile: &Path, hand_over: &dyn HandOver) -> Start {
        let name = lock_name(profile);
        let class = wide(&format!("{name}-class"));
        let title = wide(&format!("{name}-window"));
        let Some((mutex, taken)) = take_mutex(&name) else {
            return Start::First(Guard { held: None });
        };
        if taken {
            // The whole point: nothing else happens here. No settings, no migration, no credential store, no webview, no
            // gateway, no second tray icon.
            // SAFETY: a handle this process owns and does not use again.
            unsafe { CloseHandle(mutex) };
            if !hand_over.knock(&class, &title) {
                eprintln!("plinth: another Plinth already runs on this profile, but it did not answer; its window may still be starting");
            }
            return Start::Second;
        }
        // The profile is held, but with no window a later start cannot find this one. Reported, not fatal: this is still the
        // one Plinth.
        let window = create_window(&class, &title);
        if window.is_none() {
            eprintln!("plinth: the single-instance window could not be created; a second start will not find this one");
        }
        Start::First(Guard { held: Some(Held { mutex, window: window.unwrap_or(std::ptr::null_mut()) }) })
    }
}

/// The Linux half: the `flock`ed lock file, the Unix socket a second start knocks on, and the hand-over.
///
/// Both live in the session's runtime folder (see the module notes). What is deliberately *not* here: a pid check or a
/// `kill(pid, 0)` to find a stale owner. `flock` is the proof — the kernel drops it when the holder is gone, whatever ended
/// it — while a pid can be reused, and a lock file that fails the try is left alone no matter what its text says.
#[cfg(target_os = "linux")]
mod linux_impl {
    use super::{lock_name, wake, Guard, Start};
    use std::fs::{File, OpenOptions, Permissions};
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    /// The request a second start sends: one line, no arguments.
    const RAISE: &[u8] = b"raise\n";
    /// The owner's answer: the window has been asked for.
    const ANSWER: &[u8] = b"raised\n";
    /// How long a second start waits for the first one's socket. A start that races the first one's own start-up finds no
    /// socket yet, and leaving the person with nothing on screen is the bug this file is about. The same window the Windows
    /// half waits for its hidden window.
    const RETRIES: usize = 40;
    const STEP: Duration = Duration::from_millis(50);
    /// How long the second start waits for the owner's answer once the request is sent.
    const ANSWER_WAIT: Duration = Duration::from_secs(2);
    /// A client that connects and says nothing is dropped after this, so it cannot hold the owner's listener (and so a later
    /// knock) for long.
    const CLIENT_WAIT: Duration = Duration::from_secs(2);
    /// How long the listener sleeps between polls of its socket. It polls rather than blocks in `accept` so that a dropped
    /// guard stops it within one step instead of needing a wake-up connection of its own.
    const POLL: Duration = Duration::from_millis(20);
    /// The folder used when the session has no usable `XDG_RUNTIME_DIR`.
    const TMP_DIR: &str = "/tmp";
    /// The lock file and the socket of one profile, in one runtime folder.
    #[derive(Debug)]
    pub(super) struct Paths {
        pub(super) lock: PathBuf,
        pub(super) socket: PathBuf,
    }

    pub(super) fn paths(profile: &Path, dir: &Path) -> Paths {
        let name = lock_name(profile);
        Paths { lock: dir.join(format!("{name}.lock")), socket: dir.join(format!("{name}.sock")) }
    }

    /// This user's id.
    ///
    /// `getuid` is never negative, and asking the C library is the only way libstd offers to read it; the alternative — stat
    /// `/proc/self` — is Linux-shaped but not guaranteed to be mounted, so the syscall wrapper is the honest one.
    pub(super) fn our_uid() -> u32 {
        // SAFETY: `getuid` takes no arguments and cannot fail.
        unsafe { libc::getuid() }
    }

    /// The folder this start puts its lock file and socket in.
    pub(super) fn runtime_dir() -> Option<PathBuf> {
        resolve(std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from))
    }

    /// [`runtime_dir`] with the variable as an argument, so a test can call it without setting a process-wide variable.
    ///
    /// `XDG_RUNTIME_DIR` is used when it names a folder that exists, is a folder and belongs to this user: it is the session's
    /// own folder by the freedesktop spec, and where the desktop already keeps its per-session files. Anything else — a
    /// container without it, a login that does not set it, a value that names another user's folder — falls back to
    /// `/tmp/plinth-<uid>`, created (or made) 0700 and owned by this user, so no other user can read, replace or connect to
    /// the lock and its socket.
    pub(super) fn resolve(xdg: Option<PathBuf>) -> Option<PathBuf> {
        if let Some(dir) = xdg {
            if let Ok(meta) = std::fs::metadata(&dir) {
                if meta.is_dir() && meta.uid() == our_uid() {
                    return Some(dir);
                }
            }
        }
        fallback_dir()
    }

    /// `/tmp/plinth-<uid>`, private to this user, or `None` when `/tmp` holds something at that name that is not this user's
    /// own folder (a file, a symbolic link, someone else's folder — a name in a shared `/tmp` is guessable).
    pub(super) fn fallback_dir() -> Option<PathBuf> {
        let dir = PathBuf::from(format!("{TMP_DIR}/plinth-{}", our_uid()));
        for attempt in 0..2 {
            match std::fs::symlink_metadata(&dir) {
                Ok(meta) if meta.is_dir() && meta.uid() == our_uid() => {
                    // Our own folder, but a start under another umask (or an older Plinth) may have left it readable by
                    // others. It is ours to fix; a folder that will not take 0700 is not used at all.
                    if meta.permissions().mode() & 0o777 == 0o700 {
                        return Some(dir);
                    }
                    return match std::fs::set_permissions(&dir, Permissions::from_mode(0o700)) {
                        Ok(()) => Some(dir),
                        Err(e) => {
                            eprintln!("plinth: could not make the runtime folder {} private: {e}", dir.display());
                            None
                        }
                    };
                }
                Ok(_) => {
                    // Never deleted: whoever's it is, it is not ours to touch.
                    eprintln!(
                        "plinth: {} is not this user's own folder, so the single-instance lock has no private runtime folder",
                        dir.display()
                    );
                    return None;
                }
                Err(_) if attempt == 0 => match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                    Ok(()) => return Some(dir),
                    // Another start of this user created it between the two calls: read it again rather than fail the lock.
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => {
                        eprintln!("plinth: could not create the runtime folder {}: {e}", dir.display());
                        return None;
                    }
                },
                Err(_) => return None,
            }
        }
        None
    }

    /// The pid a previous or current owner wrote into the lock file, for a message only.
    fn read_pid(file: &File) -> Option<u32> {
        let mut text = String::new();
        file.try_clone().ok()?.take(64).read_to_string(&mut text).ok()?;
        text.lines().next()?.trim().parse().ok()
    }

    /// Rewrites the lock file's text with this process's pid. Only called while this process holds the lock.
    fn write_pid(file: &mut File) -> std::io::Result<()> {
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(format!("{}\n", std::process::id()).as_bytes())?;
        file.flush()
    }

    /// The hand-over to the Plinth that holds the profile, behind a trait so a test can count the knocks (and cover the
    /// owner that cannot be reached) without waiting out the real retries.
    pub(super) trait HandOver {
        /// True when the owner answered that it is bringing its window up.
        fn knock(&self, socket: &Path) -> bool;
    }

    /// The real hand-over: connect to the owner's socket, ask it for its window, and wait for its answer.
    pub(super) struct Told;

    impl HandOver for Told {
        fn knock(&self, socket: &Path) -> bool {
            for attempt in 0..RETRIES {
                if attempt > 0 {
                    std::thread::sleep(STEP);
                }
                let mut stream = match UnixStream::connect(socket) {
                    Ok(stream) => stream,
                    // No socket file yet (the owner holds the lock but has not bound its socket), or a socket file of an
                    // owner that is gone (the kernel released its lock, so this start would have been the first one): try
                    // again for the length of a start-up, then report.
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused) => continue,
                    Err(_) => return false,
                };
                let _ = stream.set_read_timeout(Some(ANSWER_WAIT));
                let _ = stream.set_write_timeout(Some(ANSWER_WAIT));
                if stream.write_all(RAISE).is_err() {
                    return false;
                }
                let mut answer = [0u8; 16];
                return match stream.read(&mut answer) {
                    Ok(n) if answer[..n].trim_ascii() == ANSWER.trim_ascii() => true,
                    _ => false,
                };
            }
            false
        }
    }

    /// What keeps the profile locked: the open `flock`ed lock file (the kernel holds the lock on it until this handle is
    /// closed or the process ends), the socket path, the stop flag and the listener thread.
    pub(super) struct Held {
        // Held for the lock: `flock` belongs to the open file, so the handle must stay open. Never read.
        _lock: File,
        socket: PathBuf,
        stop: Arc<AtomicBool>,
        listener: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for Held {
        fn drop(&mut self) {
            // The thread polls its socket with `POLL`, so this is the longest it can take.
            self.stop.store(true, Ordering::SeqCst);
            if let Some(thread) = self.listener.take() {
                let _ = thread.join();
            }
            // This socket is ours (the lock is still held here), so no other owner can be listening on it; a file left by a
            // later crash is removed by the next owner before it binds. The *lock file* is not removed: another start may be
            // opening it right now, the kernel releases its lock by itself, and that is what `plinth_runtime::filelock`
            // does with model locks for the same reason.
            let _ = std::fs::remove_file(&self.socket);
        }
    }

    /// Answers one second start: if it asked for the window, run the registered wake and tell it so.
    fn serve(mut stream: UnixStream) {
        let _ = stream.set_read_timeout(Some(CLIENT_WAIT));
        let _ = stream.set_write_timeout(Some(CLIENT_WAIT));
        let mut request = [0u8; 16];
        let Ok(read) = stream.read(&mut request) else { return };
        if request[..read].trim_ascii() != RAISE.trim_ascii() {
            return;
        }
        // The wake is the app's own (show, unminimize, focus; see `real::run`'s closure). It runs on this thread, and tauri
        // posts the window work to the event loop, so the answer below means "the window was asked for", not "it is painted"
        // — the toolkit limit the module notes name.
        let _ = wake();
        let _ = stream.write_all(ANSWER);
    }

    pub(super) fn start(profile: &Path, hand_over: &dyn HandOver) -> Start {
        let Some(dir) = runtime_dir() else {
            eprintln!(
                "plinth: there is no private runtime folder for the single-instance lock, so a second start will not find this one"
            );
            return Start::First(Guard { held: None });
        };
        let at = paths(profile, &dir);
        let mut file = match OpenOptions::new().read(true).write(true).create(true).mode(0o600).open(&at.lock) {
            Ok(file) => file,
            Err(e) => {
                eprintln!("plinth: the single-instance lock {} could not be opened: {e}", at.lock.display());
                return Start::First(Guard { held: None });
            }
        };
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                // The whole point: nothing else happens here. No settings, no migration, no credential store, no webview, no
                // gateway, no second tray icon.
                let pid = read_pid(&file);
                if !hand_over.knock(&at.socket) {
                    match pid {
                        Some(pid) => eprintln!(
                            "plinth: Plinth is already running on this profile (pid {pid}) but it did not answer; its window may still be starting. This launch is exiting"
                        ),
                        None => eprintln!(
                            "plinth: Plinth is already running on this profile but it did not answer; its window may still be starting. This launch is exiting"
                        ),
                    }
                }
                return Start::Second;
            }
            Err(std::fs::TryLockError::Error(e)) => {
                // An unusual environment (a read-only /tmp, a lock file of another user). Plinth not starting at all would
                // be worse than the port error this file removes, so this start is the first one.
                eprintln!("plinth: the single-instance lock {} could not be taken: {e}", at.lock.display());
                return Start::First(Guard { held: None });
            }
        }
        // The lock is ours. The file may be one a previous owner left behind: a socket file at this name is from an owner
        // that is gone (a crash leaves the file, never the lock), and it has to go before the bind, or two owners would answer
        // on it. Removing it is safe for the same reason: no live owner can be listening on the lock this process just took.
        let _ = std::fs::remove_file(&at.socket);
        // A file of an older Plinth (or of a person) may be readable by others: this process owns the profile now, so it is
        // also the one that makes the lock file private — and it must, since the pid in it names this process.
        if let Err(e) = file.set_permissions(Permissions::from_mode(0o600)) {
            eprintln!("plinth: the single-instance lock {} could not be made private: {e}", at.lock.display());
        }
        // The pid is what a second start names in its message. Rewritten, never trusted for anything: the lock is the proof.
        if let Err(e) = write_pid(&mut file) {
            eprintln!("plinth: the single-instance lock {} has no pid in it: {e}", at.lock.display());
        }
        let listener = match UnixListener::bind(&at.socket) {
            Ok(listener) => listener,
            Err(e) => {
                eprintln!(
                    "plinth: the activation socket {} could not be created: {e}; a second start will not be able to bring this window up",
                    at.socket.display()
                );
                return Start::First(Guard { held: Some(Held { _lock: file, socket: at.socket, stop: Arc::new(AtomicBool::new(false)), listener: None }) });
            }
        };
        let _ = listener.set_nonblocking(true);
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            std::thread::Builder::new().name("plinth-single-instance".to_string()).spawn(move || loop {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        if stop.load(Ordering::SeqCst) {
                            return;
                        }
                        serve(stream);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(POLL),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => return,
                }
            })
        };
        match &thread {
            Ok(_) => {}
            Err(e) => eprintln!(
                "plinth: the activation listener could not be started: {e}; a second start will not be able to bring this window up"
            ),
        }
        Start::First(Guard {
            held: Some(Held { _lock: file, socket: at.socket, stop, listener: thread.ok() }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A folder of this test run, created because the lock name is made from the canonical path.
    fn profile(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("plinth-si-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temp folder");
        dir
    }

    #[test]
    fn one_folder_is_one_lock_however_it_is_written() {
        let dir = profile("spellings");
        let name = lock_name(&dir);
        // The same folder, as a person or another program may write it: with a `.`, with a trailing separator. (`canonicalize`
        // is what resolves them on both platforms.)
        let dot = dir.join(".");
        let trailing = PathBuf::from(format!("{}{}", dir.display(), std::path::MAIN_SEPARATOR));
        for spelling in [dot, trailing] {
            assert_eq!(lock_name(&spelling), name, "{} names another lock", spelling.display());
        }
        // Windows does not tell a folder from the same folder in another case, so neither may a second lock. Unix paths are
        // case-sensitive: there, `.../Plinth` and `.../plinth` really are two folders.
        #[cfg(windows)]
        {
            let upper = PathBuf::from(dir.to_string_lossy().to_uppercase());
            assert_eq!(lock_name(&upper), name, "{} names another lock", upper.display());
        }
    }

    #[test]
    fn two_folders_are_two_locks() {
        assert_ne!(lock_name(&profile("one")), lock_name(&profile("two")));
    }

    #[test]
    fn the_lock_name_is_one_session_object_name() {
        let name = lock_name(&profile("object-name"));
        assert!(name.starts_with(crate::app_id::IDENTIFIER), "{name}");
        // A `\` would turn the rest into a namespace (`Global\...`), and Windows caps an object name at 260 characters. On
        // Linux it is the stem of a file name, where `/` would be a folder.
        assert!(!name.contains('\\') && !name.contains('/'), "{name}");
        assert!(name.is_ascii() && name.len() <= 260, "{name}");
        assert!(!name.contains("Global"), "the lock must stay per session, not per machine: {name}");
        // Nothing of the person's folder is in the name: it is a hash, not a path.
        assert!(!name.to_lowercase().contains("users"), "{name}");
    }

    /// The decision itself, on real mutexes: the second start of one profile is `Second` and knocks once, another profile is
    /// free, and dropping the first start's guard frees its profile again.
    #[cfg(windows)]
    #[test]
    fn a_second_start_of_the_same_profile_knocks_and_leaves() {
        struct Counter(std::sync::atomic::AtomicUsize);
        impl windows_impl::HandOver for Counter {
            fn knock(&self, class: &[u16], title: &[u16]) -> bool {
                // The knock names the window it knocks on, for the same profile.
                assert!(!class.is_empty() && !title.is_empty());
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                true
            }
        }
        let counter = Counter(std::sync::atomic::AtomicUsize::new(0));
        let dir = profile("second-start");
        let first = windows_impl::start(&dir, &counter);
        assert!(!first.is_second(), "the first start of a free profile is the first one");
        assert_eq!(counter.0.load(std::sync::atomic::Ordering::SeqCst), 0, "and it knocks on nothing");

        assert!(windows_impl::start(&dir, &counter).is_second(), "the second start of the same profile is a second one");
        assert_eq!(counter.0.load(std::sync::atomic::Ordering::SeqCst), 1, "which asked the first one to come forward");

        assert!(!windows_impl::start(&profile("another-profile"), &counter).is_second(), "another profile is free");

        drop(first);
        assert!(!windows_impl::start(&dir, &counter).is_second(), "the profile is free again once its Plinth is gone");
    }

    /// The Linux half, with real files, a real `flock` and a real Unix socket.
    #[cfg(target_os = "linux")]
    mod linux {
        use super::*;
        use linux_impl::HandOver;
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;

        /// The wake slot and `MISSED` are per process, so the tests that really knock take turns: one registered wake would
        /// otherwise answer another test's knock and count it.
        static KNOCKS: Mutex<()> = Mutex::new(());

        fn knocks() -> std::sync::MutexGuard<'static, ()> {
            KNOCKS.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// A folder of this test run's own, 0700, for the `XDG_RUNTIME_DIR` cases.
        fn runtime(name: &str) -> PathBuf {
            let dir = std::env::temp_dir().join(format!("plinth-si-rt-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("a temp runtime folder");
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("0700");
            dir
        }

        /// The lock and the socket this process would use for `dir`. `start` reads the runtime folder from the environment,
        /// so the test does the same instead of setting a process-wide variable under the other tests.
        fn lock_paths(dir: &Path) -> linux_impl::Paths {
            linux_impl::paths(dir, &linux_impl::runtime_dir().expect("a private runtime folder"))
        }

        /// A knock that is counted and never delivered, for the cases where the socket is deliberately not there.
        struct Counter(AtomicUsize);
        impl linux_impl::HandOver for Counter {
            fn knock(&self, _socket: &Path) -> bool {
                self.0.fetch_add(1, Ordering::SeqCst);
                false
            }
        }

        /// The wake the owner runs when it is knocked on.
        static WOKEN: AtomicUsize = AtomicUsize::new(0);

        #[test]
        fn the_wake_a_knock_asks_for_runs() {
            let _turn = knocks();
            // A knock of another test that found no wake registered is owed (`MISSED`), and `watch` would answer it here:
            // clear it first, so this test counts only the knocks it makes itself.
            MISSED.store(false, Ordering::SeqCst);
            WOKEN.store(0, Ordering::SeqCst);
            watch(|| {
                WOKEN.fetch_add(1, Ordering::SeqCst);
            });
            let dir = profile("wake-run");
            let first = linux_impl::start(&dir, &linux_impl::Told);
            assert!(!first.is_second(), "the first start of a free profile is the first one");
            assert_eq!(WOKEN.load(Ordering::SeqCst), 0, "and nothing was knocked on yet");
            assert!(linux_impl::Told.knock(&lock_paths(&dir).socket), "the owner's socket answers a real knock");
            assert_eq!(WOKEN.load(Ordering::SeqCst), 1, "and the registered wake ran");
            assert!(linux_impl::start(&dir, &linux_impl::Told).is_second(), "a second start of the same profile is a second one");
            assert_eq!(WOKEN.load(Ordering::SeqCst), 2, "which asked the first one to come forward");
            drop(first);
        }

        #[test]
        fn a_second_start_of_the_same_profile_knocks_and_leaves() {
            let counter = Counter(AtomicUsize::new(0));
            let dir = profile("linux-second-start");
            let first = linux_impl::start(&dir, &counter);
            assert!(!first.is_second(), "the first start of a free profile is the first one");
            assert_eq!(counter.0.load(Ordering::SeqCst), 0, "and it knocks on nothing");

            assert!(linux_impl::start(&dir, &counter).is_second(), "the second start of the same profile is a second one");
            assert_eq!(counter.0.load(Ordering::SeqCst), 1, "which asked the first one to come forward");

            assert!(!linux_impl::start(&profile("linux-another-profile"), &counter).is_second(), "another profile is free");
            assert_eq!(counter.0.load(Ordering::SeqCst), 1, "and it knocks on nothing either");

            drop(first);
            assert!(!linux_impl::start(&dir, &counter).is_second(), "the profile is free again once its Plinth is gone");
            assert_eq!(counter.0.load(Ordering::SeqCst), 1, "and the dropped one's socket does not answer anymore");
        }

        /// A lock file whose owner is gone is taken over — with its dead socket file removed before the new one binds — and
        /// a live owner's lock is never touched, whatever a knock finds there.
        #[test]
        fn a_stale_lock_is_recovered_and_a_live_one_is_left_alone() {
            use std::io::BufRead;
            let _turn = knocks();
            let dir = profile("linux-stale");
            let at = lock_paths(&dir);
            // What a `kill -9` leaves: the lock file with the dead pid, the socket file with no listener, and no lock (the
            // kernel releases that when the process ends).
            std::fs::write(&at.lock, "4242\n").expect("a stale lock file");
            let dead = std::os::unix::net::UnixListener::bind(&at.socket).expect("a stale socket file");
            drop(dead);
            assert!(at.socket.exists(), "the dead owner's socket file is still there");
            // What the kernel says about it: nothing holds the lock.
            let probe = std::fs::OpenOptions::new().read(true).write(true).open(&at.lock).expect("open");
            assert!(probe.try_lock().is_ok(), "nothing holds the stale lock");
            drop(probe);

            let first = linux_impl::start(&dir, &linux_impl::Told);
            assert!(!first.is_second(), "a stale lock is recovered, not read as a live owner");
            let pid_text = || {
                let mut text = String::new();
                std::io::BufReader::new(std::fs::File::open(&at.lock).expect("lock file")).read_line(&mut text).expect("pid");
                text.trim().to_string()
            };
            assert_eq!(pid_text(), std::process::id().to_string(), "the pid named in the lock file is this start's");
            // The dead one's socket would answer `ECONNREFUSED`; the new one answers, which proves the file was rebound.
            assert!(linux_impl::Told.knock(&at.socket), "the recovered owner answers on its own socket");
            // A live owner's lock is still there, with its pid, after a knock.
            assert_eq!(pid_text(), std::process::id().to_string(), "a live owner's lock is not removed or rewritten");
            // And a second start is a second one, not a steal.
            assert!(linux_impl::start(&dir, &linux_impl::Told).is_second(), "a live owner is not displaced");
            // The shape on disk: a lock file only this user can read or write, in a folder only this user can enter.
            assert_eq!(std::fs::metadata(&at.lock).expect("lock file").permissions().mode() & 0o777, 0o600);
            let folder = at.lock.parent().expect("folder");
            assert_eq!(std::fs::metadata(folder).expect("folder").permissions().mode() & 0o777, 0o700);
            drop(first);
            let _ = std::fs::remove_file(&at.lock);
            let _ = std::fs::remove_file(&at.socket);
        }

        /// The owner holds the profile but cannot be reached: the second start still leaves it alone, says so, and starts
        /// nothing. Nothing of the owner's (its lock file, its pid) is removed.
        #[test]
        fn an_owner_that_cannot_be_reached_still_keeps_the_profile() {
            let dir = profile("linux-unreachable");
            let first = linux_impl::start(&dir, &linux_impl::Told);
            assert!(!first.is_second());
            let at = lock_paths(&dir);
            std::fs::remove_file(&at.socket).expect("the owner's socket is removed to make it unreachable");
            let counter = Counter(AtomicUsize::new(0));
            assert!(linux_impl::start(&dir, &counter).is_second(), "an unreachable owner still holds the profile");
            assert_eq!(counter.0.load(Ordering::SeqCst), 1, "and the knock was attempted");
            // The live owner's lock file is exactly where it was, with its pid: a knock is not a sweep.
            let pid = std::fs::read_to_string(&at.lock).expect("the owner's lock file is not removed");
            assert_eq!(pid.trim(), std::process::id().to_string());
            drop(first);
            let _ = std::fs::remove_file(&at.lock);
            let _ = std::fs::remove_file(&at.socket);
        }

        #[test]
        fn the_runtime_folder_is_the_sessions_or_a_private_one_in_tmp() {
            // `XDG_RUNTIME_DIR` when it names a folder of this user ...
            let xdg = runtime("xdg");
            assert_eq!(linux_impl::resolve(Some(xdg.clone())), Some(xdg.clone()));
            // ... and the private `/tmp` folder for everything else: unset, a path that is not a folder, a folder that is not
            // there.
            let fallback = linux_impl::fallback_dir().expect("a private /tmp folder");
            assert_eq!(linux_impl::resolve(None), Some(fallback.clone()));
            assert_eq!(linux_impl::resolve(Some(xdg.join("does-not-exist"))), Some(fallback.clone()));
            let file = std::env::temp_dir().join(format!("plinth-si-not-a-dir-{}", std::process::id()));
            std::fs::write(&file, b"x").expect("a file, not a folder");
            assert_eq!(linux_impl::resolve(Some(file.clone())), Some(fallback.clone()));
            // The fallback is this user's own 0700 folder: only this user can read, replace or connect to what is kept there.
            let meta = std::fs::symlink_metadata(&fallback).expect("the fallback folder");
            assert!(meta.is_dir(), "{}", fallback.display());
            assert!(!meta.file_type().is_symlink(), "{}", fallback.display());
            assert_eq!(meta.permissions().mode() & 0o777, 0o700);
            assert_eq!(meta.uid(), linux_impl::our_uid());
            assert!(fallback.ends_with(format!("plinth-{}", linux_impl::our_uid())));
            let _ = std::fs::remove_file(&file);
            let _ = std::fs::remove_dir_all(&xdg);
        }

        #[test]
        fn the_lock_and_the_socket_are_the_profiles_own_names() {
            let dir = profile("linux-paths");
            let rt = linux_impl::runtime_dir().expect("a runtime folder");
            let at = linux_impl::paths(&dir, &rt);
            let name = lock_name(&dir);
            assert_eq!(at.lock, rt.join(format!("{name}.lock")));
            assert_eq!(at.socket, rt.join(format!("{name}.sock")));
            assert_ne!(linux_impl::paths(&profile("linux-paths-other"), &rt).lock, at.lock);
        }
    }
}
