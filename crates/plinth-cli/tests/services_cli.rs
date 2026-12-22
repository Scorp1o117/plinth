//! `plinth service …`: explicit external inference service registrations in settings.json.
//! Every test uses a private data directory under target/tmp; no real profile, network, credential or service.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or_else(|e| panic!("stdout is not one JSON object ({e}): {:?}\nstderr: {}", self.stdout, self.stderr))
    }

    fn error(&self) -> Value {
        let last = self.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default();
        let v: Value = serde_json::from_str(last).unwrap_or_else(|e| panic!("stderr does not end in a JSON object ({e}): {:?}", self.stderr));
        assert_eq!(v["schema"], 1, "{v}");
        assert!(v["error"]["code"].is_string(), "{v}");
        assert!(v["error"]["params"].is_object(), "{v}");
        v
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("services-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn command(data: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(args);
    for k in [
        "PLINTH_JSON",
        "PLINTH_LIBRARY",
        "PLINTH_SETTINGS",
        "PLINTH_DATA_DIR",
        "PLINTH_CRED_TARGET",
        "PLINTH_MANAGEMENT_KEY",
        "PLINTH_ACCESS_KEY",
        "PLINTH_REMOTE_ACCESS_KEY",
    ] {
        c.env_remove(k);
    }
    // A throw-away fixture profile: credential storage is never the real Windows profile.
    c.env("PLINTH_DATA_DIR", data);
    c
}

fn run(data: &Path, args: &[&str]) -> Out {
    let o = command(data, args).stdin(Stdio::null()).output().expect("start plinth");
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

fn run_json(data: &Path, args: &[&str]) -> Out {
    let mut a = args.to_vec();
    a.push("--json");
    run(data, &a)
}

#[test]
fn registers_lists_and_removes_external_services_without_local_instances_or_contact() {
    let d = scratch("register");
    let data = d.join("data");
    let started = Instant::now();
    // TEST-NET-1 is intentionally unreachable; registration must finish at once and never probe it.
    let add = run_json(&data, &["service", "add", "--protocol", "openai", "https://192.0.2.1:9/tenant/v1///"]);
    assert_eq!(add.code, 0, "{}", add.stderr);
    assert!(started.elapsed() < Duration::from_secs(5), "registration must not probe or contact the address");
    let v = add.json();
    assert_eq!(v["schema"], 1);
    assert_eq!(v["kind"], "external_service");
    assert_eq!(v["added"], true);
    assert_eq!(v["count"], 1);
    assert_eq!(v["service"], json!({
        "kind": "external",
        "protocol": "openai",
        "baseUrl": "https://192.0.2.1:9/tenant/v1",
        "modelsUrl": "https://192.0.2.1:9/tenant/v1/models",
        "local_instance": false,
    }));

    for spelling in ["https://192.0.2.1:9/tenant/v1/", "https://192.0.2.1:9/tenant/v1//", "https://192.0.2.1:9/tenant/v1"] {
        let again = run_json(&data, &["service", "add", "--protocol", "openai", spelling]);
        assert_eq!(again.code, 0, "{} {}", spelling, again.stderr);
        assert_eq!(again.json()["added"], false, "{spelling}");
        assert_eq!(again.json()["count"], 1, "{spelling}: identical normalized address is idempotent");
        assert_eq!(again.json()["service"]["baseUrl"], "https://192.0.2.1:9/tenant/v1", "{spelling} does not drift");
    }

    let ollama = run_json(&data, &["service", "add", "--protocol", "ollama", "https://192.0.2.1:9///"]);
    assert_eq!(ollama.code, 0, "{}", ollama.stderr);
    assert_eq!(ollama.json()["added"], true);
    assert_eq!(ollama.json()["service"]["baseUrl"], "https://192.0.2.1:9/api");
    assert_eq!(ollama.json()["service"]["modelsUrl"], "https://192.0.2.1:9/api/tags");
    assert_eq!(ollama.json()["count"], 2);

    let list = run_json(&data, &["service", "list"]);
    assert_eq!(list.code, 0, "{}", list.stderr);
    let lv = list.json();
    assert_eq!(lv["kind"], "external_services");
    assert_eq!(lv["count"], 2);
    assert!(lv.get("instances").is_none(), "external services stay separate from local instances");
    assert_eq!(lv["services"][0]["kind"], "external");
    assert_eq!(lv["services"][0]["local_instance"], false);
    assert_eq!(lv["services"][0]["protocol"], "openai");
    assert_eq!(lv["services"][1]["protocol"], "ollama");
    assert_eq!(lv["services"][1]["baseUrl"], "https://192.0.2.1:9/api");

    let file = data.join("settings.json");
    let disk: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(disk["external_services"], json!([
        { "protocol": "openai", "baseUrl": "https://192.0.2.1:9/tenant/v1" },
        { "protocol": "ollama", "baseUrl": "https://192.0.2.1:9/api" },
    ]), "only protocol and canonical base are stored: {disk}");
    for key in ["hf_token", "modelscope_token", "api_key", "apiKey", "access_key"] {
        assert!(disk.get(key).is_none(), "no key is collected or stored: {key} in {disk}");
    }
    assert!(!data.join("instances").exists(), "no local instance registry is created");

    let rm = run_json(&data, &["service", "remove", "--protocol", "openai", "https://192.0.2.1:9/tenant/v1"]);
    assert_eq!(rm.code, 0, "{}", rm.stderr);
    assert_eq!(rm.json()["removed"], true);
    assert_eq!(rm.json()["service"]["kind"], "external");
    assert_eq!(rm.json()["count"], 1);

    let missing = run_json(&data, &["service", "remove", "--protocol", "openai", "https://192.0.2.1:9/tenant/v1"]);
    assert_eq!(missing.code, 3, "removing an absent registration is missing: {}", missing.stderr);
    assert_eq!(missing.error()["error"]["code"], "invalid_request");
    let list2 = run_json(&data, &["service", "list"]);
    assert_eq!(list2.code, 0, "{}", list2.stderr);
    assert_eq!(list2.json()["count"], 1);
}

#[test]
fn rejects_malformed_registrations_without_echo_or_writes() {
    let d = scratch("reject");
    let data = d.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let file = data.join("settings.json");
    let before = br#"{"schema":1,"language":"en","gateway_port":17999}"#;
    std::fs::File::create(&file).unwrap().write_all(before).unwrap();
    let secret = "synthetic-service-secret-534";

    let bad_urls = [
        format!("https://api.example.invalid/?key={secret}"),
        "https://user:pass@api.example.invalid/v1".to_string(),
        "https://api.example.invalid/a/../v1".to_string(),
        "https://api.example.invalid/v1#fragment".to_string(),
        "localhost".to_string(),
    ];
    for url in &bad_urls {
        let out = run_json(&data, &["service", "add", "--protocol", "openai", url]);
        assert_eq!(out.code, 64, "bad address is a usage error: {} / {}", url, out.stderr);
        assert_eq!(out.error()["error"]["code"], "invalid_request");
        assert!(!out.stderr.contains(secret), "the address/secret is never echoed: {}", out.stderr);
        assert_eq!(std::fs::read(&file).unwrap(), before.to_vec(), "a refused registration writes nothing");
    }
    let bad_protocol = run_json(&data, &["service", "add", "--protocol", "auto", "https://api.example.invalid/v1"]);
    assert_eq!(bad_protocol.code, 64);
    assert_eq!(bad_protocol.error()["error"]["code"], "invalid_request");
    assert!(!bad_protocol.stderr.contains(secret));
    assert_eq!(std::fs::read(&file).unwrap(), before.to_vec(), "a refused protocol writes nothing");

    // Removing with an invalid address is also a usage error and changes nothing.
    let bad_remove = run_json(&data, &["service", "remove", "--protocol", "openai", "https://api.example.invalid/?key=x"]);
    assert_eq!(bad_remove.code, 64);
    assert_eq!(std::fs::read(&file).unwrap(), before.to_vec());
}

#[test]
fn explicit_settings_path_wins_and_keeps_unrelated_settings() {
    let d = scratch("settings");
    let data = d.join("data");
    let custom = d.join("custom.json");
    std::fs::write(&custom, r#"{"schema":1,"language":"en","gateway_port":17999,"external_services":[]}"#).unwrap();
    let custom_arg = custom.to_str().unwrap();

    let add = run_json(&data, &["service", "add", "--protocol", "ollama", "http://127.0.0.1:11434", "--settings", custom_arg]);
    assert_eq!(add.code, 0, "{}", add.stderr);
    assert_eq!(add.json()["added"], true);
    let saved: Value = serde_json::from_slice(&std::fs::read(&custom).unwrap()).unwrap();
    assert_eq!(saved["language"], "en");
    assert_eq!(saved["gateway_port"], 17999);
    assert_eq!(saved["external_services"], json!([
        { "protocol": "ollama", "baseUrl": "http://127.0.0.1:11434/api" }
    ]));
    assert!(!data.join("settings.json").exists(), "the default data profile is not touched when --settings names another file");

    let list = run_json(&data, &["service", "list", "--settings", custom_arg]);
    assert_eq!(list.code, 0, "{}", list.stderr);
    assert_eq!(list.json()["count"], 1);
    assert_eq!(list.json()["services"][0]["baseUrl"], "http://127.0.0.1:11434/api");

    let rm = run_json(&data, &["service", "remove", "--protocol", "ollama", "http://127.0.0.1:11434", "--settings", custom_arg]);
    assert_eq!(rm.code, 0, "{}", rm.stderr);
    assert_eq!(rm.json()["removed"], true);
    let saved: Value = serde_json::from_slice(&std::fs::read(&custom).unwrap()).unwrap();
    assert_eq!(saved["external_services"], json!([]));
    assert_eq!(saved["language"], "en");
    assert_eq!(saved["gateway_port"], 17999);
}
