//! The app's identity as Windows reads it.
//!
//! A toast carries an AppUserModelID, and Windows names it after the Start-menu shortcut that claims the same id; the
//! taskbar groups the window under that id too. The string exists once, as `identifier` in `tauri.conf.json`, and
//! reaches Windows twice: through the installer, which writes it on the shortcuts it creates (`${BUNDLEID}` in
//! `installer/installer.nsi`), and through this process, which sets it on itself before the first window exists.
//!
//! `build.rs` reads the identifier out of that file at build time, so this constant cannot drift from the value the
//! installer and `tauri-plugin-notification` (which passes `app.config().identifier`) use. The tests at the bottom of
//! this file fail when it does.
//!
//! What this does not change: `tauri-plugin-notification` passes the identifier only when the executable is not under
//! `target\debug` or `target\release`, and notify-rust then substitutes its PowerShell app id, so a toast from a binary
//! built by cargo (a dev run, or `target\release\plinth-desktop.exe` started by hand) still says "Windows PowerShell"
//! whatever this process claims. The installed app is the one that shows the real name.

/// The `identifier` from `tauri.conf.json`, which is also the app id a notification carries.
pub const IDENTIFIER: &str = env!("PLINTH_APP_IDENTIFIER");

/// Claims [`IDENTIFIER`] for this process.
///
/// A start from a shortcut inherits that shortcut's AppUserModelID. A start from the .exe, from the updater, from the
/// Run key or from a taskbar pin does not, and Windows then derives an id from the executable path. Setting this
/// explicitly makes every start agree with the shortcut the installer wrote, which is what keeps a notification named
/// "Plinth" and the taskbar button in one group.
///
/// Returns the HRESULT of the call: 0 when Windows took the id, and also on a platform that has no such id. A failure
/// is not fatal, the process keeps its implicit id, so `main` only reports it.
#[cfg(windows)]
pub fn claim_process_identity() -> i32 {
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    // A null-terminated UTF-16 string; Windows copies it, so the buffer only has to outlive the call.
    let id: Vec<u16> = IDENTIFIER.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { SetCurrentProcessExplicitAppUserModelID(id.as_ptr()) }
}

#[cfg(not(windows))]
pub fn claim_process_identity() -> i32 {
    0
}

#[cfg(test)]
mod tests {
    use super::IDENTIFIER;

    #[test]
    fn the_process_app_id_is_the_identifier_in_tauri_conf() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json is valid JSON");
        assert_eq!(
            conf["identifier"].as_str(),
            Some(IDENTIFIER),
            "the app id this build hands Windows is not the identifier in tauri.conf.json"
        );
    }

    #[test]
    fn the_app_id_can_be_a_shortcut_property() {
        // Windows compares it byte for byte with a shortcut's System.AppUserModel.ID and with the toast app id, and NSIS
        // carries it in a `!define`: quotes, `$` and `;` would end up in the .nsi as something else.
        assert!(!IDENTIFIER.is_empty(), "tauri.conf.json has an empty identifier");
        assert!(IDENTIFIER.len() <= 128, "{IDENTIFIER:?} is too long for an AppUserModelID");
        assert!(
            IDENTIFIER.chars().all(|c| c.is_ascii_graphic() && !matches!(c, '"' | '$' | ';')),
            "{IDENTIFIER:?} must be printable ASCII without quotes, $ or ;"
        );
    }

    #[test]
    fn the_installer_takes_the_same_string_and_does_not_type_it_again() {
        let nsi = include_str!("../installer/installer.nsi");
        assert!(
            !nsi.contains(IDENTIFIER),
            "installer.nsi types {IDENTIFIER:?} again; use ${{BUNDLEID}}, which tauri-bundler fills from the identifier"
        );
        // The shortcuts the installer creates get the property from the bundled macro; without the call the shortcuts
        // would claim nothing again, so the call is part of the contract this test keeps.
        assert!(nsi.contains("!insertmacro SetLnkAppUserModelId"), "installer.nsi no longer marks the shortcuts with the app id");
    }

    #[test]
    fn the_release_config_does_not_override_the_identifier() {
        // `scripts/release-build.ps1` bundles with `--config tauri.release.json`, which tauri merges over tauri.conf.json,
        // and the running app reads the merged value. An identifier there would split the release build's app id from
        // the one build.rs put in this binary.
        let over: serde_json::Value = serde_json::from_str(include_str!("../tauri.release.json")).expect("tauri.release.json is valid JSON");
        assert!(over.get("identifier").is_none(), "tauri.release.json overrides the identifier; keep it in tauri.conf.json only");
    }
}
