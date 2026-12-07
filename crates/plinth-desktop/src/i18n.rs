//! The language of the parts of the app that Rust words itself: the tray menu and tooltip, system notifications, the
//! window title. Everything else is worded by the UI from the same catalogs (`ui/i18n/<lang>.json`).
//!
//! The setting `ui_language` is `system` (follow the Windows display language), `zh-CN` or `en`. Anything but a Chinese
//! Windows display language reads as English.

use plinth_core::{msg::Coded, tmpl::Catalog};
use serde_json::{Map, Value};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    OnceLock,
};

const ZH_JSON: &str = include_str!("../ui/i18n/zh-CN.json");
const EN_JSON: &str = include_str!("../ui/i18n/en.json");

static ENGLISH: AtomicBool = AtomicBool::new(false);

fn zh() -> &'static Catalog {
    static C: OnceLock<Catalog> = OnceLock::new();
    C.get_or_init(|| Catalog::from_json(ZH_JSON).expect("zh-CN.json is valid"))
}

fn en() -> &'static Catalog {
    static C: OnceLock<Catalog> = OnceLock::new();
    C.get_or_init(|| Catalog::from_json(EN_JSON).expect("en.json is valid"))
}

/// The English catalog, for the log file.
pub fn english() -> &'static Catalog {
    en()
}

/// The catalog of the current language.
pub fn catalog() -> &'static Catalog {
    if is_english() {
        en()
    } else {
        zh()
    }
}

pub fn is_english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

/// `en` or `zh-CN`.
pub fn lang() -> &'static str {
    if is_english() {
        "en"
    } else {
        "zh-CN"
    }
}

/// True when the Windows display language is Chinese (any variant).
pub fn system_is_chinese() -> bool {
    #[cfg(windows)]
    {
        // LANGID of the user's display language; the low 10 bits are the primary language, 0x04 is Chinese.
        let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
        id & 0x3ff == 0x04
    }
    #[cfg(not(windows))]
    {
        std::env::var("LANG").map(|l| l.starts_with("zh")).unwrap_or(false)
    }
}

/// Is the language english for this setting value (`system`, `zh-CN`, `en`)?
pub fn resolve(setting: &str) -> bool {
    match setting {
        "en" => true,
        "zh-CN" | "zh" => false,
        _ => !system_is_chinese(),
    }
}

/// Applies the setting; returns whether the language changed.
pub fn set_from_setting(setting: &str) -> bool {
    let e = resolve(setting);
    ENGLISH.swap(e, Ordering::Relaxed) != e
}

/// A catalog key with parameters in the current language. A missing key gives the key.
pub fn tr(key: &str, params: &[(&str, Value)]) -> String {
    let m: Map<String, Value> = params.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    catalog().t(key, &m)
}

/// A coded message in the current language.
pub fn tr_coded(c: &Coded) -> String {
    catalog().msg(c.code.as_str(), &c.params)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_picks_the_language() {
        assert!(resolve("en"));
        assert!(!resolve("zh-CN"));
    }
}
