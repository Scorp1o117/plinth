//! One Plinth per profile: a second start hands its launch to the first and leaves (issue #179).
//!
//! With "close to tray" on (the default) the window's X only hides it: the app stays, the unified gateway keeps
//! 127.0.0.1:17870 and a loaded model keeps running. Double-clicking the shortcut then started a *second*
//! `plinth-desktop.exe`, which found the port taken by the first one (the one in the tray) and answered with "port 17870 is
//! already used by another program" instead of simply coming back to the window that was there all along.
//!
//! Now every start asks for its profile's single-instance lock first. "Profile" is the data folder
//! (`plinth_runtime::settings::data_dir`: `%APPDATA%\Plinth`, or `PLINTH_DATA_DIR`): `settings.json`, the gateway port and the
//! library all belong to it, so two Plinths on one folder are never right, and two on different folders are two independent
//! installations. A second start on the same profile touches nothing — no settings read, no first-start migration, no
//! credential-store entry, no webview, no engine, no gateway. It hands Windows' foreground right to the first process, tells
//! it to come to the front (out of the tray, unminimized, focused) and exits 0. The message is sent with `SendMessageW`, so it
//! arrives before the second process is gone: the window is up when the launch returns.
//!
//! Windows semantics, deliberately: the mutex and the window are named in the *session* namespace (no `Global\` prefix), like
//! every other per-user object of this app, so another Windows user — or another RDP session — logs in to their own Plinth
//! instead of finding "already running" for a window they cannot see. Windows releases the lock when the process ends, however
//! it ends, so a crash never leaves a stale lock behind.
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
//! here is the part with rules in it (the name, and `First`/`Second` with the knock that raises the first window); the raise
//! itself needs two real processes and is in `tools/proof-179-single-instance.mjs`.
//!
//! Two launches that are not a window launch are untouched: the native-step helper (`main` exits before `run`, see
//! `plinth_engines::native_step`) and the uninstaller's `--remove-cli-path` (handled first in `real::run`). The demo build
//! (`mock-backend`, the UI walkthrough scripts) has no lock at all: what those start is a throw-away profile by definition.

use std::path::Path;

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
/// Dropping it frees the profile for the next start. That happens on the way out of `real::run`, and Windows also closes the
/// mutex when a process dies, so a crash needs no sweep either.
pub struct Guard {
    // Held only for its `Drop` (and for keeping the mutex object and the window open), which is the whole of what the field
    // does: nothing reads it.
    #[cfg(windows)]
    #[allow(dead_code)]
    held: Option<windows_impl::Held>,
    #[cfg(not(windows))]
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
    #[cfg(not(windows))]
    {
        Start::First(Guard { _no_lock: () })
    }
}

/// Registers what a second start should do here: bring this instance's window to the front.
///
/// Called once, in `setup`, when the window exists. Windows only — the lock is too (the desktop build is Windows-only; see the
/// module notes) — so this is a no-op everywhere else.
pub fn watch(wake: impl Fn() + Send + Sync + 'static) {
    #[cfg(windows)]
    windows_impl::set_wake(wake);
    #[cfg(not(windows))]
    let _ = wake;
}

/// Brings a window the OS may not think much of to the front: out of the taskbar's minimised state, above the other windows,
/// with the keyboard focus.
///
/// This asks Windows, not this app: the window flags tauri keeps are what the app last *set*, and a window brought back from
/// the tray, or restored from outside the app (taskbar, Win+D), can disagree with them — which is the state issue #179 is
/// about. The right to take the foreground comes from the second process (`AllowSetForegroundWindow`, see `Told::knock`), so
/// the call is allowed here.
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
/// It has to be one Win32 object name — no `\` (Windows reads that as a namespace prefix), short enough for the 260-character
/// limit, and identical for two spellings of one folder. The folder path itself is a poor fit: it is long, it can hold any
/// character a directory name can, and it would put a user name into a name every program in the session can see. The hash is
/// of [`profile_text`], so it is the canonical folder that counts.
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

/// What [`lock_name`] hashes: the folder's canonical path, in lower case.
///
/// Windows does not tell `C:\Users\Ada\AppData\Roaming\Plinth` from `c:\users\ada\appdata\roaming\plinth`, nor a folder from the
/// same folder written with a `.` or a trailing separator, so no two of those may produce two locks. `canonicalize` is what
/// resolves them (and a junction), which is why `start` creates the folder first. A folder that cannot even be created keeps
/// the path as it was written: two Plinths then differ only in an environment that is broken anyway.
pub fn profile_text(profile: &Path) -> String {
    let canonical = std::fs::canonicalize(profile).unwrap_or_else(|_| profile.to_path_buf());
    canonical.to_string_lossy().to_lowercase()
}

/// The Windows half: the mutex, the hidden window a second start knocks on, and the hand-over.
#[cfg(windows)]
mod windows_impl {
    use super::{lock_name, Guard, Start};
    use std::path::Path;
    use std::sync::{Arc, Mutex, OnceLock};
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

    /// What the first process does when it is knocked on: raise the app's own window.
    ///
    /// A plain `Fn` and not an `AppHandle`: this module knows nothing about the window, the app state or the log, and
    /// `real::run` hands over a closure that does (and writes a log line, which is how the owner can see that a second start
    /// was folded into this one).
    fn wake_slot() -> &'static Mutex<Option<Arc<dyn Fn() + Send + Sync>>> {
        static WAKE: OnceLock<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> = OnceLock::new();
        WAKE.get_or_init(|| Mutex::new(None))
    }

    pub(super) fn set_wake(wake: impl Fn() + Send + Sync + 'static) {
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        *wake_slot().lock().unwrap() = Some(wake.clone());
        // A second start that knocked while this one was still building its window (the lock and the window come first, the
        // app handle a second later) is answered now, instead of leaving that launch with nothing on screen.
        if MISSED.swap(false, std::sync::atomic::Ordering::SeqCst) {
            wake();
        }
    }

    /// A knock arrived before `set_wake`: the wake it asked for is still owed.
    static MISSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// Runs the registered wake. Called from `wndproc`, i.e. on the main thread inside the message loop, which is why the
    /// sender's `SendMessageW` returns only once the window has been raised.
    fn wake() {
        // Cloned out of the slot so nothing holds that lock while the window is raised (which emits an event to the webview).
        let wake = wake_slot().lock().unwrap().clone();
        match wake {
            Some(wake) => wake(),
            None => MISSED.store(true, std::sync::atomic::Ordering::SeqCst),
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
        // The same folder, as a person or another program may write it: with a `.`, with a trailing separator, in another
        // case (Windows does not tell those apart, so neither may a second lock).
        let dot = dir.join(".");
        let trailing = PathBuf::from(format!("{}{}", dir.display(), std::path::MAIN_SEPARATOR));
        let upper = PathBuf::from(dir.to_string_lossy().to_uppercase());
        for spelling in [dot, trailing, upper] {
            assert_eq!(lock_name(&spelling), name, "{} names another lock", spelling.display());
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
        // A `\` would turn the rest into a namespace (`Global\...`), and Windows caps an object name at 260 characters.
        assert!(!name.contains('\\'), "{name}");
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
}
