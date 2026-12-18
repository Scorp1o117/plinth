//! The UI catalogs (`plinth-desktop/ui/i18n`) against the table of message codes.
//!
//! Every code has its keys in both languages, every template parses, every parameter a template reads is declared by
//! its code, and every declared parameter is used. The two catalogs have the same keys.

use plinth_core::{
    msg::{Code, Shape},
    tmpl::{Catalog, Template},
};
use serde_json::{json, Map};
use std::collections::BTreeSet;

/// Parameters a code carries as data (for the log, the diagnostics zip or a button) that no sentence needs to show.
const DATA_ONLY: &[(&str, &str)] = &[
    ("core_hash_mismatch", "actual"),
    ("core_hash_mismatch", "expected"),
    ("link_failed", "cross_volume"),
    ("link_failed", "size"),
    ("json_unreadable", "detail"),
    ("hub_auth_required", "what"),
    ("hub_unreachable", "attempts"),
    ("hub_unreachable", "what"),
    ("hub_http", "endpoint"),
    ("hub_http", "what"),
    ("hub_bad_response", "detail"),
    ("hub_bad_response", "endpoint"),
    ("hub_bad_response", "what"),
    ("hub_bad_header", "kind"),
    ("hub_header_too_large", "cap"),
    ("hub_header_too_large", "needed"),
    ("no_build", "engine"),
    ("engine_hash_mismatch", "actual"),
    ("engine_hash_mismatch", "expected"),
    ("already_running", "id"),
    ("start_out_of_memory", "detail"),
    ("start_port_in_use", "detail"),
    ("start_unknown_arch", "detail"),
    ("download_hash_mismatch", "actual"),
    ("download_hash_mismatch", "expected"),
    ("all_endpoints_failed", "attempts"),
    ("file_not_found", "file"),
    // The import refusal names the file count; the folder it refused is data — the log line and the
    // issue prefill name it, the sentence says "this folder".
    ("import_too_big", "path"),
    // The gateway's 404 lists the routed ids as data for the API client; the library sentence does not name them.
    ("model_not_found", "known"),
    // The engine-move failure keeps the operation and the OS error number as data; the sentence shows the path and detail.
    ("engine_install_move_failed", "operation"),
    ("engine_install_move_failed", "os_error"),
    // The unpack write failure keeps the operation and the OS error number as data too.
    ("engine_install_write_failed", "operation"),
    ("engine_install_write_failed", "os_error"),
];

const ZH: &str = include_str!("../../plinth-desktop/ui/i18n/zh-CN.json");
const EN: &str = include_str!("../../plinth-desktop/ui/i18n/en.json");

fn catalogs() -> (Catalog, Catalog) {
    (Catalog::from_json(ZH).expect("zh-CN.json is a flat object of strings"), Catalog::from_json(EN).expect("en.json is a flat object of strings"))
}

fn keys_of(code: Code) -> Vec<String> {
    let w = code.as_str();
    match code.shape() {
        Shape::Text => vec![format!("msg.{w}")],
        Shape::WhatWhy => vec![format!("msg.{w}.what"), format!("msg.{w}.why")],
    }
}

#[test]
fn locale_markers_and_sentence_separator() {
    let (zh, en) = catalogs();
    assert!(!zh.english && en.english, "_locale must be zh-CN in zh-CN.json and en in en.json");
    assert_eq!(zh.get("sep.sentence"), Some("。"));
    assert_eq!(en.get("sep.sentence"), Some(". "));
}

#[test]
fn both_catalogs_have_the_same_keys() {
    let (zh, en) = catalogs();
    let (a, b): (BTreeSet<_>, BTreeSet<_>) = (zh.entries.keys().cloned().collect(), en.entries.keys().cloned().collect());
    let only_zh: Vec<_> = a.difference(&b).collect();
    let only_en: Vec<_> = b.difference(&a).collect();
    assert!(only_zh.is_empty() && only_en.is_empty(), "only in zh-CN: {only_zh:?}; only in en: {only_en:?}");
}

#[test]
fn every_code_has_its_keys_in_both_languages() {
    let (zh, en) = catalogs();
    let mut missing = vec![];
    for c in Code::ALL {
        for k in keys_of(*c) {
            for (lang, cat) in [("zh-CN", &zh), ("en", &en)] {
                if cat.get(&k).is_none_or(str::is_empty) {
                    missing.push(format!("{lang}: {k}"));
                }
            }
        }
    }
    assert!(missing.is_empty(), "{} missing: {missing:#?}", missing.len());
}

#[test]
fn no_message_key_without_a_code() {
    let (zh, _) = catalogs();
    let known: BTreeSet<String> = Code::ALL.iter().flat_map(|c| keys_of(*c)).collect();
    let stray: Vec<_> = zh.entries.keys().filter(|k| k.starts_with("msg.") && !known.contains(*k)).collect();
    assert!(stray.is_empty(), "keys with no code: {stray:?}");
}

#[test]
fn every_template_parses() {
    let (zh, en) = catalogs();
    let mut bad = vec![];
    for (lang, cat) in [("zh-CN", &zh), ("en", &en)] {
        for (k, v) in &cat.entries {
            if let Err(e) = Template::parse(v) {
                bad.push(format!("{lang} {k}: {e}"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn templates_read_only_declared_params_and_use_all_of_them() {
    let (zh, en) = catalogs();
    let mut problems = vec![];
    for c in Code::ALL {
        let declared: BTreeSet<String> = c.params().iter().map(|s| s.to_string()).collect();
        for (lang, cat) in [("zh-CN", &zh), ("en", &en)] {
            let mut used = BTreeSet::new();
            for k in keys_of(*c) {
                if let Some(Ok(t)) = cat.get(&k).map(Template::parse) {
                    used.extend(t.params());
                }
            }
            for u in used.difference(&declared) {
                problems.push(format!("{lang} {}: reads {{{u}}}, which the code does not declare", c.as_str()));
            }
            for d in declared.difference(&used) {
                if DATA_ONLY.contains(&(c.as_str(), d.as_str())) {
                    continue;
                }
                problems.push(format!("{lang} {}: declares {d}, which no template uses", c.as_str()));
            }
        }
    }
    assert!(problems.is_empty(), "{} problems: {problems:#?}", problems.len());
}

#[test]
fn sentences_end_the_way_each_language_writes_them() {
    let (zh, en) = catalogs();
    let mut bad = vec![];
    for (k, v) in &zh.entries {
        if k.starts_with("msg.") && v.trim_end().ends_with('。') {
            bad.push(format!("zh-CN {k}: ends with 。"));
        }
    }
    for c in Code::ALL {
        if c.shape() == Shape::WhatWhy {
            let what = en.get(&format!("msg.{}.what", c.as_str())).unwrap_or("");
            if what.trim_end().ends_with('.') {
                bad.push(format!("en msg.{}.what ends with a period (the catalog joins what and why)", c.as_str()));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn english_display_comes_from_the_english_catalog() {
    let c = plinth_core::msg::Coded::new(Code::NoModelRunning);
    assert_eq!(c.english(), en_text("msg.no_model_running"));
    assert_ne!(c.english(), "msg.no_model_running", "en.json must hold the text, not the key");
}

fn en_text(key: &str) -> String {
    let (_, en) = catalogs();
    en.get(key).unwrap().to_string()
}

#[test]
fn a_missing_shard_is_only_called_renamed_when_a_renamed_copy_was_found() {
    let (zh, en) = catalogs();
    let missing = "Qwen4-35B-A3B-UD-Q6_K_XL-00002-of-00002.gguf";
    let renamed = "Swift-Qwen4-35B-A3B-GSQ-RCO-IQ3_XXS-00002-of-00002-2.gguf";
    let mut p = Map::new();
    p.insert("expected".into(), json!(2));
    p.insert("missing".into(), json!(missing));
    let mut ple = Map::new();
    ple.insert("model".into(), json!("Qwen4-35B-A3B-UD-Q6_K_XL-00001-of-00002.gguf"));
    ple.insert("tensor".into(), json!("per_layer_token_embd.weight"));
    ple.insert("file".into(), json!(missing));
    // issue #338: the log showed an empty `renamed` yet still said a downloader renamed it.
    // A missing value, null, an empty string and the literal "none" all pick the none branch.
    for value in [None, Some(json!(null)), Some(json!("")), Some(json!("none"))] {
        for map in [&mut p, &mut ple] {
            match value.clone() {
                Some(v) => map.insert("renamed".into(), v),
                None => map.remove("renamed"),
            };
        }
        for (lang, cat, generic, specific) in [
            ("en", &en, "If a download tool renamed a part", "looks renamed by a downloader"),
            ("zh-CN", &zh, "如果某个分片被下载工具改了名", "看起来被下载工具改了名"),
        ] {
            let empty = cat.msg("shard_missing", &p);
            assert!(empty.contains(missing) && empty.contains(generic), "{lang}: {empty}");
            assert!(!empty.contains(specific) && !empty.contains("  "), "{lang}: {empty}");
            let no_ple = cat.msg("strata_no_ple_source", &ple);
            assert!(!no_ple.contains(specific), "{lang}: {no_ple}");
            assert!(!no_ple.contains(if lang == "en" { "downloader" } else { "下载工具" }), "{lang}: {no_ple}");
        }
    }
    for (lang, cat, specific) in [("en", &en, "looks renamed by a downloader"), ("zh-CN", &zh, "看起来被下载工具改了名")] {
        p.insert("renamed".into(), json!(renamed));
        ple.insert("renamed".into(), json!(renamed));
        let found = cat.msg("shard_missing", &p);
        assert!(found.contains(renamed) && found.contains(specific), "{lang}: {found}");
        assert!(!found.contains("If a download tool renamed a part") && !found.contains("如果某个分片被下载工具改了名") && !found.contains("  "), "{lang}: {found}");
        let ple_found = cat.msg("strata_no_ple_source", &ple);
        assert!(ple_found.contains(renamed) && ple_found.contains(specific), "{lang}: {ple_found}");
        assert!(!ple_found.contains("  "), "{lang}: {ple_found}");
    }
    // Choosing a PLE file is offered only after the split set is in place, never as a way around the shard check.
    assert!(en.msg("strata_no_ple_source", &ple).contains("once every piece is in place"), "{}", en.msg("strata_no_ple_source", &ple));
    assert!(zh.msg("strata_no_ple_source", &ple).contains("所有分片就位后"), "{}", zh.msg("strata_no_ple_source", &ple));
}

/// The catalog keys the Linux build shows as they are: the hardware summary and its notes, the command-line
/// install lines, and the engine-update notes. The same sentence is read on Windows and Linux, so none of them may
/// name something only Windows has. The strings that are genuinely Windows-specific live in keys the Linux path does
/// not reach (the firewall card, the startup switch) or are marked as such.
#[test]
fn the_messages_the_linux_build_shows_name_no_windows_only_thing() {
    const LINUX_READABLE: &[&str] = &[
        // hardware summary (plinth-runtime, hardware/summary.rs)
        "msg.hw_cpu",
        "msg.hw_cpu_threads",
        "msg.hw_cpu_unknown",
        "msg.hw_memory",
        "msg.hw_memory_unknown",
        "msg.hw_gpu",
        "msg.hw_gpu_no_vram",
        "msg.hw_gpu_integrated",
        "msg.hw_gpu_none",
        "msg.hw_headline_gpu",
        "msg.hw_headline_ram",
        "msg.hw_headline_class",
        "msg.hw_suits",
        "msg.hw_drive",
        "msg.hw_volume",
        "msg.hw_storage_unknown",
        "msg.hw_tip_not_nvidia",
        "msg.hw_tip_no_cuda",
        "msg.hw_tip_ram_big",
        "msg.hw_tip_ram_small",
        "msg.hw_tip_disk_low",
        "msg.hw_tip_hdd",
        // install and engine notes
        "msg.cli_not_installed",
        "msg.cli_path_failed",
        "msg.engine_choice_no_package",
        "msg.engine_choice_unlisted",
        "msg.engine_choice_fallback",
        "msg.engine_note_llama",
        "msg.engine_note_strata",
        "msg.engine_note_polystrata",
        "msg.engine_note_basalt",
        "msg.smoke_no_server",
        "settings.cli_title",
        "settings.cli_intro",
        "settings.cli_missing",
        "settings.cli_location",
        "settings.cli_try_short",
        "settings.cli_try_full",
        "settings.cli_add_to_path",
        "settings.cli_add_to_path_hint",
        "settings.cli_added",
        "settings.cli_removed",
        // engine-update notes
        "engupd.gpus.strata",
        "engupd.gpus.polystrata",
        "engupd.gpus.basalt",
        "engupd.derived.compatible",
        "engupd.derived.small_rebuild",
        "engupd.derived.needs_conversion",
        "engupd.derived.kept_old",
    ];
    // A Windows-only word or path in one of these is what issue #87 fixes: the Linux build reads the same sentence.
    const WINDOWS_ONLY: &[&str] = &["Windows", "plinth.exe", "llama-server.exe", "%APPDATA%", "%LOCALAPPDATA%", "AppData", "HKCU", "PowerShell"];
    let (zh, en) = catalogs();
    let mut bad = vec![];
    for (lang, cat) in [("zh-CN", &zh), ("en", &en)] {
        for key in LINUX_READABLE {
            let Some(text) = cat.get(key) else {
                bad.push(format!("{lang} {key}: missing"));
                continue;
            };
            for word in WINDOWS_ONLY {
                if text.contains(word) {
                    bad.push(format!("{lang} {key}: names {word}: {text}"));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{} Linux-readable message(s) still name Windows:\n{bad:#?}", bad.len());
}
