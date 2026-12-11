//! Windows' security policy against the engine binaries (issue #172).
//!
//! Plinth's engines are unsigned builds. Windows' Smart App Control (on, or in its evaluation mode) and a WDAC or AppLocker
//! application control policy refuse to create a process for a program that is not signed or has no reputation, and so does an
//! antivirus that quarantined the download; the refusal reaches Plinth as `CreateProcess` failing with `os error 4551` —
//! "应用程序控制策略已阻止此文件" / "This file has been blocked by your application control policy". Told only that, a person
//! cannot know that Plinth is fine and their Windows is refusing it, nor what to do about it, so this module does two things:
//!
//! - [`is_policy_block`] recognises that refusal (and its neighbours: Defender's "blocked because it contains a virus", the
//!   group-policy refusals), so the start failure becomes [`Code::StartBlockedByAppControl`] instead of a generic
//!   "the engine did not start" ([`crate::error::Error::start_spawn`]).
//! - [`smart_app_control`] reads whether Smart App Control is on, so the prepare page and the engine card can say so before a
//!   start is attempted. It reads one documented registry value, answers [`SmartAppControl::Unknown`] for anything else (an
//!   older Windows, a policy that is not there, a non-Windows host) and the hint is then simply not shown: a warning that
//!   guesses is worse than none.
//!
//! [`Code::StartBlockedByAppControl`]: plinth_core::msg::Code::StartBlockedByAppControl

use std::sync::OnceLock;

use plinth_core::msg::{Code, Coded};

/// Windows' own record of the Smart App Control policy: `VerifiedAndReputablePolicyState` is 0 (off), 1 (on/enforcing) or 2
/// (evaluation mode, which still refuses what enforcement would).
#[cfg(windows)]
const POLICY_KEY: &str = r"SYSTEM\CurrentControlSet\Control\CI\Policy";
#[cfg(windows)]
const POLICY_VALUE: &str = "VerifiedAndReputablePolicyState";

/// What Windows says about Smart App Control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmartAppControl {
    /// Off: nothing checks the signature of a program Plinth starts.
    Off,
    /// On, enforcing: a program without a signature or a good reputation is blocked.
    On,
    /// Evaluation mode: the policy runs, and still refuses what it would refuse when on.
    Evaluation,
    /// Windows did not say (an older Windows without Smart App Control, no such value, or not Windows at all).
    Unknown,
}

impl SmartAppControl {
    /// Whether this state refuses an engine binary Plinth starts.
    pub fn blocks_unsigned(self) -> bool {
        matches!(self, SmartAppControl::On | SmartAppControl::Evaluation)
    }

    /// The value as the desktop reads it (`settings.app_control.state`), so the page can word the same state differently
    /// later without a second guess at the registry.
    pub fn as_str(self) -> &'static str {
        match self {
            SmartAppControl::Off => "off",
            SmartAppControl::On => "on",
            SmartAppControl::Evaluation => "evaluation",
            SmartAppControl::Unknown => "unknown",
        }
    }

    /// The registry value's meaning; anything Windows did not document as a state is `Unknown`, never a guess.
    pub fn from_value(value: Option<u32>) -> SmartAppControl {
        match value {
            Some(0) => SmartAppControl::Off,
            Some(1) => SmartAppControl::On,
            Some(2) => SmartAppControl::Evaluation,
            _ => SmartAppControl::Unknown,
        }
    }
}

/// The state Windows reports for Smart App Control, read once per process: no plan, start or settings read may turn into a
/// registry trip of its own, and the answer only changes when the person changes it in Windows Security (which asks for a
/// restart of the app to be reflected — a stale `Off` costs nothing, a stale `On` is re-read on the next launch).
pub fn smart_app_control() -> SmartAppControl {
    static STATE: OnceLock<SmartAppControl> = OnceLock::new();
    *STATE.get_or_init(read)
}

/// Reads the policy value. Any failure is `Unknown`: a policy key a machine does not have is not an error and is not worth a
/// log line.
#[cfg(windows)]
fn read() -> SmartAppControl {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;
    let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(POLICY_KEY, KEY_READ) else {
        return SmartAppControl::Unknown;
    };
    SmartAppControl::from_value(key.get_value::<u32, _>(POLICY_VALUE).ok())
}

#[cfg(not(windows))]
fn read() -> SmartAppControl {
    SmartAppControl::Unknown
}

/// The quiet notice for the prepare page and the engine card when this PC's policy would refuse an unsigned engine, worded
/// by the UI from [`Code::AppControlBlocksEngines`]. `None` (the usual case) when it would not, or when the probe could not
/// tell: nothing is warned about on a guess.
pub fn blocks_unsigned_notice() -> Option<Coded> {
    notice_for(smart_app_control())
}

/// [`blocks_unsigned_notice`] for a given state (the tests read every branch without touching this PC's policy).
pub fn notice_for(state: SmartAppControl) -> Option<Coded> {
    state.blocks_unsigned().then(|| Coded::new(Code::AppControlBlocksEngines))
}

/// The Windows status codes of a refusal by policy rather than by Plinth or by a broken build (winerror.h):
/// `ERROR_APPLICATION_CONTROL_POLICY_BLOCKED` (4551, the one the issue reported), `ERROR_VIRUS_INFECTED` (225, Defender
/// refusing an unsigned download it called malware), `ERROR_ACCESS_DISABLED_BY_POLICY` (1260) and
/// `ERROR_ACCESS_DISABLED_NO_SAFER_UI_BY_POLICY` (1261).
const POLICY_CODES: &[i32] = &[4551, 225, 1260, 1261];

/// Whether a failed `CreateProcess` was Windows' security policy refusing the program, rather than anything about Plinth, the
/// model or the build: application control (Smart App Control, WDAC, AppLocker), Defender refusing a download it called
/// malware, a group policy. The status code is the reliable half; the text catches a refusal that reached Plinth as a
/// sentence (an engine's own log line, a test's message, a status printed in hex).
pub fn is_policy_block(error: &std::io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| POLICY_CODES.contains(&code)) || is_policy_block_text(&error.to_string())
}

/// [`is_policy_block`] for text: Windows' own words in both languages, the decimal and hexadecimal spellings of its status,
/// the group-policy refusals and Defender's refusal of a file it called a virus. Kept narrow on purpose — a generic "access
/// denied" is not a policy block and must not be worded as one.
pub fn is_policy_block_text(text: &str) -> bool {
    let low = text.to_lowercase();
    low.contains("os error 4551")
        || low.contains("0x11c7")
        || low.contains("application control policy")
        || text.contains("应用程序控制策略")
        || low.contains("blocked by group policy")
        || text.contains("已被组策略阻止")
        || low.contains("disabled by policy")
        || low.contains("virus or potentially unwanted software")
        || text.contains("病毒或潜在的垃圾软件")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #172: the status the reporter's Windows sent, and the neighbouring refusals by policy, are recognised; the
    /// ordinary failures of a start (a missing file, a wrong interpreter path) are not.
    #[test]
    fn a_refusal_by_policy_is_recognised_and_nothing_else_is() {
        assert!(is_policy_block(&std::io::Error::from_raw_os_error(4551)), "ERROR_APPLICATION_CONTROL_POLICY_BLOCKED");
        assert!(is_policy_block(&std::io::Error::from_raw_os_error(225)), "ERROR_VIRUS_INFECTED");
        assert!(is_policy_block(&std::io::Error::from_raw_os_error(1260)), "ERROR_ACCESS_DISABLED_BY_POLICY");
        assert!(is_policy_block(&std::io::Error::from_raw_os_error(1261)), "ERROR_ACCESS_DISABLED_NO_SAFER_UI_BY_POLICY");
        for e in [
            std::io::Error::from_raw_os_error(2),  // ERROR_FILE_NOT_FOUND: a build that is not there
            std::io::Error::from_raw_os_error(5),  // ERROR_ACCESS_DENIED
            std::io::Error::from_raw_os_error(193), // ERROR_BAD_EXE_FORMAT
            std::io::Error::other("could not start"),
        ] {
            assert!(!is_policy_block(&e), "{e} is not a policy block");
        }
    }

    /// The same refusal in words: what Windows actually wrote for 4551, and what a log line keeps of it.
    #[test]
    fn the_refusal_is_recognised_in_its_own_words() {
        let zh = "could not start D:\\Plinth\\engines\\llama_cpp\\b12971-cuda13\\llama-server.exe: 应用程序控制策略已阻止此文件。 (os error 4551)";
        assert!(is_policy_block_text(zh));
        assert!(is_policy_block_text("CreateProcess failed: This file has been blocked by your application control policy"));
        assert!(is_policy_block_text("os error 4551"));
        assert!(is_policy_block_text("the error was 0x11C7"));
        assert!(is_policy_block_text("This program is blocked by group policy."));
        assert!(is_policy_block_text("Operation did not complete successfully because the file contains a virus or potentially unwanted software."));
        // an engine that could not read its model, or a plain permission problem, is never worded as a policy block
        assert!(!is_policy_block_text("error loading model: unknown model architecture"));
        assert!(!is_policy_block_text("Access is denied. (os error 5)"));
        assert!(!is_policy_block_text(""));
    }

    /// The probe answers what the registry means, and `Unknown` for everything it cannot read — the hint is then not shown
    /// instead of being wrong.
    #[test]
    fn the_policy_state_is_read_from_the_documented_value_only() {
        assert_eq!(SmartAppControl::from_value(Some(0)), SmartAppControl::Off);
        assert_eq!(SmartAppControl::from_value(Some(1)), SmartAppControl::On);
        assert_eq!(SmartAppControl::from_value(Some(2)), SmartAppControl::Evaluation);
        for unknown in [None, Some(3), Some(99), Some(u32::MAX)] {
            assert_eq!(SmartAppControl::from_value(unknown), SmartAppControl::Unknown, "{unknown:?}");
        }
        assert!(!SmartAppControl::Off.blocks_unsigned() && !SmartAppControl::Unknown.blocks_unsigned());
        assert!(SmartAppControl::On.blocks_unsigned() && SmartAppControl::Evaluation.blocks_unsigned());
        assert_eq!((SmartAppControl::On.as_str(), SmartAppControl::Off.as_str()), ("on", "off"));
    }

    /// The hint exists exactly when the policy would refuse an unsigned engine, and it is the code the catalogs word.
    #[test]
    fn the_hint_appears_only_when_the_policy_would_refuse_the_engine() {
        for off in [SmartAppControl::Off, SmartAppControl::Unknown] {
            assert!(notice_for(off).is_none(), "{off:?} must be quiet");
        }
        for on in [SmartAppControl::On, SmartAppControl::Evaluation] {
            let c = notice_for(on).expect("the hint");
            assert_eq!(c.code, Code::AppControlBlocksEngines);
            assert!(c.missing().is_empty(), "{c:?}");
        }
    }

    /// Reading this PC's policy never panics and never invents a state; on a host that is not Windows it is `Unknown`.
    #[test]
    fn the_probe_is_quiet_where_it_cannot_tell() {
        let s = smart_app_control();
        assert_eq!(s, smart_app_control(), "the answer is read once");
        #[cfg(not(windows))]
        assert_eq!(s, SmartAppControl::Unknown);
        #[cfg(windows)]
        assert!(matches!(s, SmartAppControl::Off | SmartAppControl::On | SmartAppControl::Evaluation | SmartAppControl::Unknown));
    }
}
