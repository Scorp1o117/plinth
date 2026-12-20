use super::*;
use plinth_runtime::secrets::MemorySecrets;
use serde_json::json;
use std::sync::atomic::Ordering;

const FAKE: &str = "synthetic-530-do-not-use";

fn input() -> Save {
    serde_json::from_value(json!({
        "baseUrl": "https://provider.invalid/team/v1",
        "model": "org/model",
        "apiKey": FAKE,
        "previousRef": null
    })).unwrap()
}

fn first() -> String { "a".repeat(43) }
fn second() -> String { "b".repeat(43) }

#[test]
fn round_trip_exposes_only_a_reference_and_tracks_the_key_for_diagnostics() {
    let store = MemorySecrets::default();
    assert!(read(&store).unwrap().is_none());
    let profile = save(&store, input(), first()).unwrap();
    let out = serde_json::to_value(&profile).unwrap();
    assert_eq!(out, json!({"baseUrl": "https://provider.invalid/team/v1", "model":"org/model", "keyRef": first()}));
    assert_eq!(serde_json::to_value(read(&store).unwrap()).unwrap(), out);
    assert!(!diag::redact(&format!("failure {FAKE}")).contains(FAKE));
    assert!(!format!("{store:?}").contains(FAKE));
    remove(&store, KeyRef { key_ref: first() }).unwrap();
    assert!(store.get(SLOT).unwrap().is_none());
    assert!(!diag::redact(FAKE).contains(FAKE));
}

#[test]
fn no_silent_rebinding_or_stale_delete() {
    let store = MemorySecrets::default();
    save(&store, input(), first()).unwrap();
    let mut change = input();
    change.base_url = "https://other.invalid/v1".into();
    assert_eq!(save(&store, change, second()).err(), Some(STALE));
    let mut change = input();
    change.previous_ref = Some(first());
    change.api_key = "another-fake-530".into();
    change.model = "model-2".into();
    save(&store, change, second()).unwrap();
    assert_eq!(remove(&store, KeyRef { key_ref: first() }), Err(STALE));
    let latest = read(&store).unwrap().unwrap();
    assert_eq!(latest.key_ref, second());
    assert_eq!(latest.model, "model-2");
    assert!(!store.get(SLOT).unwrap().unwrap().contains(FAKE));
}

#[test]
fn invalid_or_credential_bearing_metadata_never_reaches_the_store() {
    let store = MemorySecrets::default();
    for base in [
        "https://user:pass@host.invalid", "https://host.invalid/?key=abc",
        "https://host.invalid/#frag",
        "https://host.invalid/synthetic-530-do-not-use",
    ] {
        let mut req = input();
        req.base_url = base.into();
        assert_eq!(save(&store, req, first()).err(), Some(INVALID));
    }
    for key in ["", "x\ny", "  "] {
        let mut req = input();
        req.api_key = key.into();
        assert_eq!(save(&store, req, first()).err(), Some(INVALID));
    }
    let mut req = input();
    req.model = FAKE.into();
    assert_eq!(save(&store, req, first()).err(), Some(INVALID));
    assert!(store.get(SLOT).unwrap().is_none());
}

#[test]
fn failed_write_preserves_old_binding_and_read_errors_do_not_overwrite() {
    let store = MemorySecrets::default();
    save(&store, input(), first()).unwrap();
    let mut change = input();
    change.previous_ref = Some(first());
    store.fail_writes.store(true, Ordering::SeqCst);
    assert_eq!(save(&store, change, second()).err(), Some(STORE));
    store.fail_writes.store(false, Ordering::SeqCst);
    store.fail_reads.store(true, Ordering::SeqCst);
    assert_eq!(save(&store, input(), second()).err(), Some(STORE));
    assert_eq!(remove(&store, KeyRef { key_ref: first() }), Err(STORE));
    store.fail_reads.store(false, Ordering::SeqCst);
    assert_eq!(read(&store).unwrap().unwrap().key_ref, first());
    store.set(SLOT, FAKE).unwrap();
    assert_eq!(read(&store).err(), Some(STORE));
}

#[cfg(windows)]
#[test]
fn oversized_replacements_do_not_enter_the_redaction_list() {
    let store = MemorySecrets::default();
    save(&store, input(), first()).unwrap();
    let prior = store.get(SLOT).unwrap().unwrap();
    store.fail_writes.store(true, Ordering::SeqCst);
    for i in 0..32 {
        let mut req = input();
        req.previous_ref = Some(first());
        req.model = r#"模型"\"#.into();
        let key = format!("synthetic-growth-{i:02}-{}", "k".repeat(3000));
        req.api_key = key.clone();
        assert_eq!(save(&store, req, second()).err(), Some("byok_too_large"));
        assert!(!diag::is_tracked(&key));
    }
    assert!(store.get(SLOT).unwrap().as_deref() == Some(prior.as_str()));
    assert_eq!(read(&store).unwrap().unwrap().key_ref, first());
    assert!(!diag::redact(FAKE).contains(FAKE));

    // Once a write is attempted, its outcome may be uncertain. Keep masking the candidate.
    let mut req = input();
    req.previous_ref = Some(first());
    let candidate = "synthetic-attempted-write";
    req.api_key = candidate.into();
    assert_eq!(save(&store, req, second()).err(), Some(STORE));
    assert!(!diag::redact(candidate).contains(candidate));
    assert!(!format!("{store:?}").contains(FAKE));
}

#[derive(Debug, Default)]
struct Sticky(MemorySecrets);

impl SecretStore for Sticky {
    fn get(&self, name: &str) -> plinth_runtime::Result<Option<String>> { self.0.get(name) }
    fn set(&self, name: &str, value: &str) -> plinth_runtime::Result<()> { self.0.set(name, value) }
    fn delete(&self, _: &str) -> plinth_runtime::Result<()> { Ok(()) }
}

#[test]
fn failed_os_delete_is_detected_by_readback() {
    let store = Sticky::default();
    save(&store, input(), first()).unwrap();
    assert_eq!(remove(&store, KeyRef { key_ref: first() }), Err(STORE));
    assert_eq!(read(&store).unwrap().unwrap().key_ref, first());
}

#[cfg(not(windows))]
#[test]
fn unsupported_store_never_opens_a_plaintext_fallback() {
    assert_eq!(current().err(), Some("byok_unavailable"));
    assert_eq!(replace(input()).err(), Some("byok_unavailable"));
    assert_eq!(delete(KeyRef { key_ref: first() }), Err("byok_unavailable"));
}

#[test]
fn a_replacement_with_a_different_service_requires_a_new_key_and_reference() {
    let store = MemorySecrets::default();
    save(&store, input(), first()).unwrap();
    let mut change = input();
    change.base_url = "https://other.invalid/v1".into();
    change.previous_ref = Some(first());
    change.api_key.clear();
    assert_eq!(save(&store, change, second()).err(), Some(INVALID));
    let unchanged = read(&store).unwrap().unwrap();
    assert_eq!(unchanged.key_ref, first());
    assert_eq!(unchanged.base_url, input().base_url);
    let mut replacement = input();
    replacement.previous_ref = Some(first());
    replacement.base_url = "https://other.invalid/v1".into();
    replacement.api_key = "replacement-530-fake".into();
    let updated = save(&store, replacement, second()).unwrap();
    assert_eq!(updated.key_ref, second());
    assert_eq!(updated.base_url, "https://other.invalid/v1");
    assert_eq!(remove(&store, KeyRef { key_ref: first() }), Err(STALE));
}

#[derive(Debug, Default)]
struct Unchanged(MemorySecrets);

impl SecretStore for Unchanged {
    fn get(&self, name: &str) -> plinth_runtime::Result<Option<String>> { self.0.get(name) }
    fn set(&self, _: &str, _: &str) -> plinth_runtime::Result<()> { Ok(()) }
    fn delete(&self, name: &str) -> plinth_runtime::Result<()> { self.0.delete(name) }
}

#[test]
fn successful_write_without_matching_readback_does_not_publish_a_reference() {
    let store = Unchanged::default();
    save(&store.0, input(), first()).unwrap();
    let mut replacement = input();
    replacement.previous_ref = Some(first());
    assert_eq!(save(&store, replacement, second()).err(), Some(STORE));
    assert_eq!(read(&store).unwrap().unwrap().key_ref, first());
}

#[cfg(windows)]
mod process;

#[cfg(windows)]
#[test]
fn credential_limit_counts_serialized_utf8_bytes_and_preserves_the_old_binding() {
    let store = MemorySecrets::default();
    let mut req = input();
    req.model = r#"模型"\"#.into();
    let seed = save(&store, req, first()).unwrap();
    let initial = store.get(SLOT).unwrap().unwrap();
    let key_len = 2560 - (initial.len() - FAKE.len());
    let replacement = |len: usize, previous_ref: String| Save {
        model: seed.model.clone(),
        api_key: "X".repeat(len),
        previous_ref: Some(previous_ref),
        ..input()
    };
    save(&store, replacement(key_len - 1, first()), second()).unwrap();
    assert_eq!(store.get(SLOT).unwrap().unwrap().len(), 2559);
    save(&store, replacement(key_len, second()), first()).unwrap();
    let prior = store.get(SLOT).unwrap().unwrap();
    assert_eq!(prior.len(), 2560);
    assert!(serde_json::from_str::<Binding>(&prior).unwrap().api_key == "X".repeat(key_len));

    // Distinguish a rejected request from an attempted vault write.
    store.fail_writes.store(true, Ordering::SeqCst);
    assert_eq!(save(&store, replacement(key_len + 1, first()), second()).err(), Some("byok_too_large"));
    let mut wide = replacement(key_len, first());
    wide.model.push('字');
    assert_eq!(save(&store, wide, second()).err(), Some("byok_too_large"));
    assert_eq!(save(&store, replacement(key_len, first()), second()).err(), Some(STORE));
    assert!(store.get(SLOT).unwrap().as_deref() == Some(prior.as_str()));
    assert_eq!(read(&store).unwrap().unwrap().key_ref, first());
}

#[test]
fn target_check_only_accepts_the_current_reference_and_returns_public_metadata() {
    let store = MemorySecrets::default();
    assert_eq!(checked_profile(&store, &first()).err(), Some(STALE));
    save(&store, input(), first()).unwrap();
    let checked = checked_profile(&store, &first()).unwrap();
    let public = serde_json::to_value(checked).unwrap();
    assert_eq!(public, json!({"baseUrl":input().base_url,"model":input().model,"keyRef":first()}));
    for extra in ["model", "baseUrl", "apiKey", "messages"] {
        let mut forged = json!({"keyRef":first()});
        forged[extra] = json!("unexpected");
        assert!(serde_json::from_value::<KeyRef>(forged).is_err());
    }

    let mut next = input();
    next.previous_ref = Some(first());
    next.base_url = "https://replacement.invalid/v1".into();
    next.model = "new-model".into();
    next.api_key = "fake-replacement-only".into();
    save(&store, next, second()).unwrap();
    assert_eq!(checked_profile(&store, &first()).err(), Some(STALE));
    let live = checked_profile(&store, &second()).unwrap();
    assert_eq!(live.base_url, "https://replacement.invalid/v1");
    assert_eq!(live.model, "new-model");
    store.fail_reads.store(true, Ordering::SeqCst);
    assert_eq!(checked_profile(&store, &second()).err(), Some(STORE));
    store.fail_reads.store(false, Ordering::SeqCst);
    remove(&store, KeyRef { key_ref: second() }).unwrap();
    assert_eq!(checked_profile(&store, &second()).err(), Some(STALE));
}

#[test]
fn invalid_raw_urls_are_rejected_without_losing_legacy_profiles() {
    let cases: Vec<(String, Option<String>)> = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"), "/tools/byok-url-cases.json"
    ))).unwrap();
    for (base_url, error) in cases {
        let store = MemorySecrets::default();
        let req = || Save { base_url: base_url.clone(), ..input() };
        let Some(error) = error.as_deref() else {
            save(&store, req(), first()).unwrap();
            assert_eq!(preview_profile(&store, &first()).unwrap().base_url, base_url);
            continue;
        };
        store.fail_writes.store(true, Ordering::SeqCst);
        assert_eq!(save(&store, req(), first()).err(), Some(error));
        assert!(store.get(SLOT).unwrap().is_none());
        store.fail_writes.store(false, Ordering::SeqCst);
        save(&store, input(), first()).unwrap();
        let prior = store.get(SLOT).unwrap();
        let replacement = Save { previous_ref: Some(first()), ..req() };
        assert_eq!(save(&store, replacement, second()).err(), Some(error));
        assert!(store.get(SLOT).unwrap() == prior);

        // These malformed prefixes could be stored because the path supplied ://.
        if error == "byok_url_prefix" && !matches!(base_url.as_str(),
            "https:example.invalid/path://v1" | "http:/example.invalid/path://v1"
        ) {
            continue;
        }
        let legacy_path = base_url.starts_with("https://") && base_url.contains('\u{feff}');
        if error == "byok_url_chars" && !legacy_path {
            continue;
        }
        let mut legacy: Binding = serde_json::from_str(&prior.unwrap()).unwrap();
        legacy.profile.base_url = base_url.clone();
        let raw = serde_json::to_string(&legacy).unwrap();
        store.set(SLOT, &raw).unwrap();
        let public = read(&store).unwrap().unwrap();
        assert_eq!(public.base_url, base_url);
        assert!(!serde_json::to_string(&public).unwrap().contains(FAKE));
        assert_eq!(preview_profile(&store, &second()).err(), Some(STALE));
        assert_eq!(preview_profile(&store, &first()).err(), Some(error));
        assert_eq!(remove(&store, KeyRef { key_ref: second() }), Err(STALE));
        assert!(store.get(SLOT).unwrap().as_deref() == Some(raw.as_str()));
        let fixed = Save { previous_ref: Some(first()), ..input() };
        save(&store, fixed, second()).unwrap();
        assert_eq!(preview_profile(&store, &first()).err(), Some(STALE));
        assert_eq!(preview_profile(&store, &second()).unwrap().base_url, input().base_url);

        store.set(SLOT, &raw).unwrap();
        remove(&store, KeyRef { key_ref: first() }).unwrap();
        assert!(read(&store).unwrap().is_none());
    }
}
