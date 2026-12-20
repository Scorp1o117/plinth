//! Standard v1 never serializes RunInfo, engine responses, paths or error strings.
use super::*;
use reqwest::Client;
use std::collections::BTreeMap;

const TARGETS: [u64; 3] = [512, 2048, 8192];
const OUTPUT: u64 = 256;
type Issues = Vec<&'static str>;

fn add(issues: &mut Issues, issue: &'static str) {
    if !issues.contains(&issue) {
        issues.push(issue);
    }
}

fn positive(value: f64) -> Option<f64> {
    (value.is_finite() && value > 0. && value <= 1e9).then_some(value)
}
fn count(v: &Value) -> Option<u64> {
    v.as_u64().filter(|n| *n <= 1_000_000_000)
}

#[derive(Default)]
struct Reading {
    prompt: Option<u64>,
    generated: Option<u64>,
    first: Option<f64>,
    last: Option<f64>,
    engine: Option<(f64, f64)>,
    cached: Option<u64>,
    evaluated: Option<u64>,
    issues: Issues,
}
impl Reading {
    fn event(&mut self, v: &Value, ms: f64) {
        if !v["error"].is_null() {
            add(&mut self.issues, "request_failed");
        }
        if !completions_text(v).is_empty() {
            self.first.get_or_insert(ms);
            self.last = Some(ms);
        }
        let usage = &v["usage"];
        self.prompt = count(&usage["prompt_tokens"]).or(self.prompt);
        self.generated = count(&usage["completion_tokens"]).or(self.generated);
        let t = &v["timings"];
        self.evaluated = count(&t["prompt_n"]).or(self.evaluated);
        self.cached = count(&t["cache_n"])
            .or_else(|| count(&usage["prompt_tokens_details"]["cached_tokens"]))
            .or(self.cached);
        if count(&t["cache_n"]).unwrap_or(0) > 0
            || count(&usage["prompt_tokens_details"]["cached_tokens"]).unwrap_or(0) > 0
        {
            add(&mut self.issues, "cache_enabled");
        }
        if v.pointer("/choices/0/reasoning_content")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
            || count(&usage["completion_tokens_details"]["reasoning_tokens"]).unwrap_or(0) > 0
        {
            add(&mut self.issues, "thinking_enabled");
        }
        if v.pointer("/choices/0/finish_reason")
            .and_then(Value::as_str)
            == Some("stop")
        {
            add(&mut self.issues, "early_stop");
        }
        if let (Some(p), Some(d)) = (
            t["prompt_per_second"].as_f64().and_then(positive),
            t["predicted_per_second"].as_f64().and_then(positive),
        ) {
            self.engine = Some((p, d));
        }
    }
    fn cache_verified(&self) -> bool {
        self.cached == Some(0) || (self.prompt.is_some() && self.prompt == self.evaluated)
    }
    fn round(mut self, target: u64) -> Value {
        if self.prompt.is_none() || self.generated.is_none() {
            add(&mut self.issues, "missing_counts");
        }
        if self.prompt.is_some_and(|n| n != target) {
            add(&mut self.issues, "input_mismatch");
        }
        if let Some(n) = self.generated {
            if n != OUTPUT {
                add(
                    &mut self.issues,
                    if n < OUTPUT {
                        "early_stop"
                    } else {
                        "output_mismatch"
                    },
                );
            }
        }
        let first = self.first.and_then(positive);
        let (p, d, src) = if let Some((p, d)) = self.engine {
            (Some(p), Some(d), "engine")
        } else {
            let p = self
                .prompt
                .zip(first)
                .and_then(|(n, f)| positive(n as f64 * 1000. / f));
            let d = self
                .generated
                .zip(first.zip(self.last))
                .and_then(|(n, (f, l))| positive(n.saturating_sub(1) as f64 * 1000. / (l - f)));
            (
                p,
                d,
                if p.is_some() || d.is_some() {
                    "measured"
                } else {
                    "unknown"
                },
            )
        };
        if p.is_none() || d.is_none() || first.is_none() {
            add(&mut self.issues, "missing_metrics");
        }
        json!({"prompt_tokens":self.prompt,"generated_tokens":self.generated,"ttft_ms":first,"prefill_tps":p,"decode_tps":d,"speed_source":src,"issues":self.issues})
    }
}

async fn request(
    c: &Client,
    port: u16,
    alias: &str,
    prompt: &str,
    max: u32,
    cancel: &mut watch::Receiver<bool>,
) -> Reading {
    let mut m = Reading::default();
    let mut body = bench_body(BenchKind::Completions, alias, prompt, max);
    body["seed"] = json!(1);
    let work = async {
        let req = c.post(api_url(port, "/v1/completions")).json(&body);
        let start = Instant::now();
        let Ok(resp) = req.send().await else {
            return false;
        };
        if !resp.status().is_success() {
            return false;
        }
        let mut stream = resp.bytes_stream();
        let mut parser = SseParser::default();
        while let Some(Ok(bytes)) = stream.next().await {
            if bytes.len() + parser.buf.len() > 1_048_576 {
                return false;
            }
            for item in parser.push(&bytes) {
                let Some(v) = item else { return true };
                m.event(&v, start.elapsed().as_secs_f64() * 1000.);
            }
        }
        false
    };
    let result = tokio::select! {biased; _=cancel.wait_for(|v|*v)=>"cancelled", ok=work=>if ok{""}else{"request_failed"}};
    if !result.is_empty() {
        add(&mut m.issues, result);
    }
    m
}

// Use the loaded tokenizer to cut a deterministic prefix. Never report its
// prediction as usage. Engines without /tokenize fall back to warm-up scaling.
async fn material(c: &Client, port: u16, target: u64, warm: Option<u64>) -> String {
    let text = prompt_words(target as u32 + 64);
    let tokenize = async |s: &str| -> Option<usize> {
        let v: Value = c
            .post(api_url(port, "/tokenize"))
            .timeout(Duration::from_secs(3))
            .json(&json!({"content":s,"add_special":true}))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        Some(v["tokens"].as_array()?.len())
    };
    let (mut lo, mut hi) = (0, text.len());
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let Some(n) = tokenize(&text[..mid]).await else {
            break;
        };
        match n.cmp(&(target as usize)) {
            std::cmp::Ordering::Equal => return text[..mid].to_string(),
            std::cmp::Ordering::Less => lo = mid + 1,
            _ if mid > 0 => hi = mid - 1,
            _ => break,
        }
    }
    prompt_words(
        ((target - 20) * 128 / warm.unwrap_or(148).saturating_sub(20).max(1)).clamp(1, 16384)
            as u32,
    )
}

fn case(target: u64, rounds: Vec<Value>, mut issues: Issues, synthetic: bool) -> Value {
    let mut failed = 0;
    for r in &rounds {
        for item in r["issues"].as_array().unwrap() {
            let s = item.as_str().unwrap();
            if s == "request_failed" {
                failed += 1;
            }
            // Only the closed set generated by Reading::round can reach here.
            for code in [
                "request_failed",
                "cancelled",
                "missing_counts",
                "input_mismatch",
                "early_stop",
                "output_mismatch",
                "missing_metrics",
                "cache_enabled",
                "thinking_enabled",
            ] {
                if s == code {
                    add(&mut issues, code);
                }
            }
        }
        if r["speed_source"] != rounds[0]["speed_source"] {
            add(&mut issues, "mixed_sources");
        }
    }
    let status = if issues.contains(&"cancelled") {
        "cancelled"
    } else if issues.contains(&"warmup_failed")
        || failed == 3
        || (rounds.is_empty() && issues.contains(&"request_failed"))
    {
        "failed"
    } else if rounds.is_empty() {
        "skipped"
    } else if rounds.len() != 3
        || rounds.iter().any(|r| r["issues"] != json!([]))
        || issues.contains(&"mixed_sources")
        || issues.contains(&"request_failed")
    {
        "partial"
    } else {
        "complete"
    };
    let comparable = !synthetic && status == "complete" && issues.is_empty();
    let mut median = json!({"ttft_ms":null,"prefill_tps":null,"decode_tps":null});
    if status == "complete" {
        for key in ["prefill_tps", "decode_tps", "ttft_ms"] {
            // Only a finite measured value counts: a missing reading is never
            // treated as zero or allowed to shift the middle of three rounds.
            let mut values = rounds
                .iter()
                .filter_map(|r| r[key].as_f64())
                .filter(|v| v.is_finite())
                .collect::<Vec<_>>();
            if values.len() == 3 {
                values.sort_by(f64::total_cmp);
                median[key] = json!(values[1]);
            }
        }
    }
    json!({"target_prompt_tokens":target,"status":status,"issues":issues,"comparable":comparable,"rounds":rounds,"median":median})
}

fn public_model(id: &str, rev: &str, file_name: &str) -> Value {
    // Only known public repositories. Never infer public visibility from
    // a syntactically valid owner/name, or copy a file name or local alias.
    let public = matches!(
        id,
        "Qwen/Qwen3-0.6B-GGUF"
            | "Qwen/Qwen3-4B-GGUF"
            | "Qwen/Qwen3-8B-GGUF"
            | "Qwen/Qwen3-14B-GGUF"
            | "Qwen/Qwen3-32B-GGUF"
            | "Qwen/Qwen2.5-0.5B-Instruct-GGUF"
            | "Qwen/Qwen2.5-7B-Instruct-GGUF"
            | "unsloth/Qwen3-8B-GGUF"
            | "unsloth/Qwen3-4B-GGUF"
            | "unsloth/Qwen3-30B-A3B-GGUF"
    );
    let revision = public
        .then_some(rev)
        .filter(|r| *r == "main" || (r.len() == 40 && r.bytes().all(|b| b.is_ascii_hexdigit())));
    let q = plinth_hub::repo::quant_label(file_name)
        .map(|q| q.to_ascii_uppercase())
        .filter(|q| {
            matches!(
                q.trim_start_matches("UD-"),
                "Q2_K"
                    | "Q3_K_S"
                    | "Q3_K_M"
                    | "Q3_K_L"
                    | "Q4_0"
                    | "Q4_1"
                    | "Q4_K_S"
                    | "Q4_K_M"
                    | "Q4_K_XL"
                    | "Q5_0"
                    | "Q5_1"
                    | "Q5_K_S"
                    | "Q5_K_M"
                    | "Q6_K"
                    | "Q8_0"
                    | "IQ4_XS"
                    | "F16"
                    | "BF16"
                    | "F32"
            )
        });
    json!({"public_id":public.then_some(id),"revision":revision,"quantization":q})
}
fn model(root: &std::path::Path, path: &std::path::Path) -> Value {
    let mut parts = path
        .strip_prefix(root.join("models"))
        .ok()
        .into_iter()
        .flat_map(|p| p.iter())
        .map(|s| s.to_str().unwrap_or(""));
    let id = format!(
        "{}/{}",
        parts.next().unwrap_or(""),
        parts.next().unwrap_or("")
    );
    let rev = parts.next().unwrap_or("");
    public_model(
        &id,
        rev,
        path.file_name().and_then(|s| s.to_str()).unwrap_or(""),
    )
}
fn model_from_library_id(id: &str) -> Value {
    let parts: Vec<&str> = id.split('/').collect();
    if parts.len() < 4
        || parts
            .iter()
            .any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains('\\'))
    {
        return public_model("", "", "");
    }
    public_model(
        &format!("{}/{}", parts[0], parts[1]),
        parts[2],
        parts.last().copied().unwrap_or(""),
    )
}
fn model_for_run(root: &std::path::Path, run: &RunInfo) -> Value {
    let under_models = run.model_path.strip_prefix(root.join("models")).is_ok();
    let from_path = model(root, &run.model_path);
    if !under_models && from_path["public_id"].is_null() {
        if let Some(id) = run.model_library_id.as_deref() {
            let from_id = model_from_library_id(id);
            if !from_id["public_id"].is_null() {
                return from_id;
            }
        }
    }
    from_path
}
fn chip(s: &str) -> Option<String> {
    let s = s.replace("(R)", "").replace("(TM)", "").replace("(tm)", "");
    let s = s.split(" @ ").next().unwrap_or("");
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    // Windows CPU names usually start with a generation ("12th Gen Intel(R) Core(TM) ..."),
    // which is public model metadata, not a private identifier. Keep the generation and
    // check the vendor word directly after "Gen"; GPUs keep the first-word rule.
    let words = s.split(' ').collect::<Vec<_>>();
    let vendor = if words.get(1).is_some_and(|w| *w == "Gen") {
        *words.get(2)?
    } else {
        *words.first()?
    };
    (matches!(
        vendor,
        "NVIDIA"
            | "GeForce"
            | "Intel"
            | "AMD"
            | "Apple"
            | "Radeon"
            | "Qualcomm"
            | "ARM"
            | "Snapdragon"
    ) && s.len() <= 80
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ._+-".contains(&b))
        && s.split(' ').all(|w| {
            let lower = w.to_ascii_lowercase();
            w.len() <= 18
                && !w.contains('_')
                && ![
                    "sk-", "gpu-", "serial", "uuid", "token", "bearer", "secret", "username",
                    "password", "api-key", "ghp", "private", "sn-",
                ]
                .iter()
                .any(|p| lower.starts_with(p))
        }))
    .then_some(s)
}
fn build(s: &str) -> Option<&str> {
    let version = s.strip_prefix(['b', 'v']).unwrap_or(s);
    (!version.is_empty()
        && s.len() <= 40
        && version.starts_with(|c: char| c.is_ascii_digit())
        && version
            .bytes()
            .all(|b| b.is_ascii_digit() || b".-".contains(&b)))
    .then_some(s)
}
/// Parse only typed settings from the final successful launch. Never keep
/// a command line, a user flag, a path, a device identifier or an alias.
pub(crate) fn launch_settings(
    spec: &crate::types::LaunchSpec,
    opts: &crate::types::LaunchOptions,
) -> Value {
    if spec.engine != EngineId::LlamaCpp || !opts.extra_args.is_empty() {
        return Value::Null;
    }
    project_flags(&spec.args)
}

/// The same projection for a launch spec recorded by an instance runner (the contract's
/// `Entry.started.spec`). It is computed once, next to the started runner generation, so a later
/// saved preset or definition edit can never be mistaken for the running launch's settings.
pub(crate) fn launch_settings_contract(
    spec: &crate::contract::LaunchSpec,
    opts: &crate::types::LaunchOptions,
) -> Value {
    if spec.engine_id.as_engine_id() != Some(EngineId::LlamaCpp) || !opts.extra_args.is_empty() {
        return Value::Null;
    }
    project_flags(&spec.args)
}
fn project_flags(args: &[String]) -> Value {
    let flag = |key: &str| {
        args.windows(2)
            .rev()
            .find(|p| p[0] == key)
            .map(|p| p[1].as_str())
    };
    let number = |key: &str| {
        flag(key)
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|v| *v <= 1_000_000_000)
    };
    let kv = flag("--cache-type-k")
        .filter(|k| Some(*k) == flag("--cache-type-v"))
        .filter(|s| matches!(*s, "f16" | "f32" | "bf16" | "q8_0" | "q4_0"));
    // llama.cpp's `-ngl 99` is Plinth's full-offload sentinel, not a claim that the
    // model has 99 layers. Keep explicit counts as numbers and report the sentinel as "all".
    let gpu_layers = flag("-ngl")
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|v| *v <= 1_000_000_000)
        .map(|n| if n == 99 { json!("all") } else { json!(n) })
        .unwrap_or(Value::Null);
    // CPU expert placement is part of the effective placement: `--cpu-moe` keeps all
    // experts on the CPU and `--n-cpu-moe N` keeps the first N layers' experts there.
    // A malformed or partial flag is unknown (null), never silently treated as off.
    let mut cpu_moe = json!("off");
    let mut cpu_moe_unknown = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--cpu-moe" | "-cmoe" => {
                cpu_moe = json!("all");
                i += 1;
            }
            "--n-cpu-moe" | "-ncmoe" => {
                let Some(next) = args.get(i + 1) else {
                    cpu_moe_unknown = true;
                    break;
                };
                match next.parse::<u32>().ok().filter(|v| *v <= 1_000_000_000) {
                    Some(0) => {
                        cpu_moe = json!("off");
                        i += 2;
                    }
                    Some(n) => {
                        cpu_moe = json!(n);
                        i += 2;
                    }
                    None => {
                        cpu_moe_unknown = true;
                        break;
                    }
                }
            }
            _ if arg.starts_with("--cpu-moe")
                || arg.starts_with("-cmoe")
                || arg.starts_with("--n-cpu-moe")
                || arg.starts_with("-ncmoe") =>
            {
                cpu_moe_unknown = true;
                break;
            }
            _ => i += 1,
        }
    }
    let cpu_moe = if cpu_moe_unknown { Value::Null } else { cpu_moe };
    json!({
      "n_gpu_layers":gpu_layers, "n_threads":number("-t"), "n_batch":number("-b"),
      "flash_attn":match flag("-fa"){Some("on")=>Some(true),Some("off")=>Some(false),_=>None},
      "cache_type_k":kv, "total_slots":number("-np"), "cpu_moe":cpu_moe
    })
}

fn metadata(
    root: &std::path::Path,
    run: &RunInfo,
    props: &Value,
    cpu: Option<String>,
    synthetic: bool,
) -> (Value, Issues) {
    let mut issues = vec![];
    let mut cards = BTreeMap::new();
    for gpu in &run.hardware.gpus {
        *cards
            .entry((chip(&gpu.name), gpu.vram_total_mib))
            .or_insert(0u32) += 1;
    }
    let gpus=cards.into_iter().map(|((model,vram),count)| {
        json!({"model":model,"count":count,"vram_mib":(vram>0).then_some(vram)})
    }).collect::<Vec<_>>();
    let cpu = cpu.as_deref().and_then(chip);
    let ram = run.hardware.ram_total_bytes / 1048576;
    let model = model_for_run(root, run);
    if model["public_id"].is_null() {
        issues.push("private_model");
    }
    let version = build(&run.build.version).or_else(|| {
        run.commit
            .as_deref()
            .filter(|s| (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()))
    });
    if version.is_none()
        || cpu.is_none()
        || ram == 0
        || model["revision"].is_null()
        || model["quantization"].is_null()
        || gpus
            .iter()
            .any(|g| g["model"].is_null() || g["vram_mib"].is_null())
    {
        issues.push("missing_metadata");
    }
    let raw_cpu_moe = if !props["cpu_moe"].is_null() {
        &props["cpu_moe"]
    } else {
        &props["default_generation_settings"]["cpu_moe"]
    };
    let cpu_moe = match raw_cpu_moe {
        Value::String(s) if s == "off" => json!("off"),
        Value::String(s) if s == "all" => json!("all"),
        Value::Number(n) if n.as_u64() == Some(0) => json!("off"),
        Value::Number(n) => n
            .as_u64()
            .filter(|n| *n > 0 && *n <= 1_000_000_000)
            .map(|n| json!(n))
            .unwrap_or(Value::Null),
        _ => Value::Null,
    };
    let effective_cpu_moe = matches!(cpu_moe.as_str(), Some("all"))
        || cpu_moe.as_u64().is_some_and(|n| n > 0);
    let o = &run.options;
    let t = &o.tuning;
    let custom = !o.extra_args.is_empty()
        || o.mtp
        || o.draft_model.is_some()
        || o.n_cpu_moe.is_some()
        || o.cpu_moe_all
        || o.ple_gguf.is_some()
        || t.drafting.is_some()
        || t.devices
            .as_ref()
            .is_some_and(|devices| *devices != crate::hardware::Devices::Auto)
        || effective_cpu_moe
        || !run.hardware.gpus.is_empty() && o.force_cpu;
    if custom {
        issues.push("custom");
    }
    // Only runtime observations are eligible. A launch preference can be
    // overridden by the adapter and is not proof of the effective setting.
    let value = |key: &str| {
        count(&props[key]).or_else(|| count(&props["default_generation_settings"][key]))
    };
    let ctx = count(&props["default_generation_settings"]["n_ctx"]).filter(|v| *v > 0);
    let flash = props["flash_attn"]
        .as_bool()
        .or_else(|| props["default_generation_settings"]["flash_attn"].as_bool());
    let kv = props["cache_type_k"]
        .as_str()
        .or_else(|| props["default_generation_settings"]["cache_type_k"].as_str())
        .filter(|s| matches!(*s, "f16" | "f32" | "bf16" | "q8_0" | "q4_0"))
        .filter(|s| props["cache_type_v"].as_str().is_none_or(|v| v == *s));
    let raw_gpu_layers = if !props["n_gpu_layers"].is_null() {
        &props["n_gpu_layers"]
    } else {
        &props["default_generation_settings"]["n_gpu_layers"]
    };
    let gpu_layers = if raw_gpu_layers.as_str() == Some("all") {
        json!("all")
    } else {
        value("n_gpu_layers").map(|n| json!(n)).unwrap_or(Value::Null)
    };
    let settings = json!({
        "context_tokens":ctx, "cache":"off", "thinking":"off", "custom":custom,
        "gpu_layers":gpu_layers, "threads":value("n_threads").filter(|v|*v>0),
        "batch_size":value("n_batch").filter(|v|*v>0),
        "flash_attention":match flash {Some(true)=>"on",Some(false)=>"off",None=>"unknown"},
        "kv_type":kv, "parallel_slots":value("total_slots").filter(|v|*v>0),
        "cpu_moe":cpu_moe
    });
    if settings["parallel_slots"] != 1
        || settings
            .as_object()
            .unwrap()
            .values()
            .any(|v| v.is_null() || v == "unknown")
    {
        issues.push("unknown_settings");
    }
    (
        json!({"protocol":"plinth-bench/v1","material":"plinth-words/v1","synthetic":synthetic,"target_output_tokens":OUTPUT,"concurrency":1,
        "model":model,"engine":{"name":run.engine.as_str(),"build":version},"hardware":{"cpu":cpu,"ram_mib":(ram>0).then_some(ram),"gpus":gpus},"settings":settings}),
        issues,
    )
}

fn cpu_label(me: &Inner) -> Option<String> {
    #[cfg(test)]
    if let Some(label) = me.cpu_label_override.lock().unwrap().clone() {
        return label;
    }
    #[cfg(not(test))]
    let _ = me;
    plinth_runtime::hardware::cpu_label()
}

pub(super) async fn run(
    me: &Inner,
    host: &EngineHost,
    run: &RunInfo,
    mut cancel: watch::Receiver<bool>,
) -> Value {
    let before = host.metrics.model_status();
    let _busy = host.metrics.begin_request();
    host.gateway.touch_activity();
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(180))
        .build()
        .ok();
    let port = run.port;
    let props = async {
        client
            .as_ref()?
            .get(api_url(port, "/props"))
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .ok()?
            .json::<Value>()
            .await
            .ok()
    };
    let mut props =
        tokio::select! {p=props=>p.unwrap_or_default(),_=cancel.wait_for(|v|*v)=>Value::Null};
    let flags = host.bench_settings(&run.instance).await;
    if !props.is_object() {
        props = json!({});
    }
    if let Some(fields) = flags.as_object() {
        for (k, v) in fields {
            if props[k].is_null() && props["default_generation_settings"][k].is_null() {
                props[k] = v.clone();
            }
        }
    }
    let (mut report, mut base) = metadata(
        me.library.root(),
        run,
        &props,
        cpu_label(me),
        false,
    );
    let ctx = report["settings"]["context_tokens"].as_u64();
    let valid = || {
        host.running()
            .is_some_and(|r| r.generation == run.generation)
    };
    let supported = bench_kind(run.engine) == BenchKind::Completions && !run.options.embedding;
    if !supported {
        report["settings"]["cache"] = json!("unknown");
        report["settings"]["thinking"] = json!("unknown");
        add(&mut base, "unknown_settings");
    }
    let mut warm_count = None;
    me.bench.step("warm-up", 0);
    let warm = if *cancel.borrow() {
        "cancelled"
    } else if !supported || ctx.is_some_and(|n| n < 768) {
        "skipped"
    } else if let Some(c) = client.as_ref().filter(|_| valid()) {
        let w = request(c, port, &run.alias, &prompt_words(128), 16, &mut cancel).await;
        warm_count = w.prompt;
        for (issue, setting) in [("cache_enabled", "cache"), ("thinking_enabled", "thinking")] {
            if w.issues.contains(&issue) {
                add(&mut base, issue);
                report["settings"][setting] = json!("on");
            }
        }
        if *cancel.borrow() {
            "cancelled"
        } else if w.first.is_none()
            || !w.issues.is_empty()
            || w.generated != Some(16)
            || w.prompt.is_none_or(|n| n == 0)
        {
            "failed"
        } else {
            "ok"
        }
    } else {
        "failed"
    };
    report["warmup"] = json!(warm);
    let start = metrics::now_ms();
    let interval = host.metrics.interval();
    let mut cases = vec![];
    let mut unverified_cache = warm != "ok";
    for (idx, target) in TARGETS.into_iter().enumerate() {
        let mut issues = base.clone();
        let mut rounds = vec![];
        if *cancel.borrow() {
            add(&mut issues, "cancelled");
        } else if !supported {
            add(&mut issues, "unsupported");
        } else if ctx.is_some_and(|n| n < target + OUTPUT) {
            add(&mut issues, "context_limit");
        } else if warm != "ok" {
            add(&mut issues, "warmup_failed");
        } else if let Some(c) = &client {
            let prompt = tokio::select! {p=material(c,port,target,warm_count)=>p,_=cancel.wait_for(|v|*v)=>String::new()};
            for j in 0..3 {
                if *cancel.borrow() {
                    add(&mut issues, "cancelled");
                    break;
                }
                if !valid() {
                    add(&mut issues, "request_failed");
                    break;
                }
                me.bench
                    .step(&format!("{target} · {}/3", j + 1), 1 + idx as u32 * 3 + j);
                let m = request(c, port, &run.alias, &prompt, OUTPUT as u32, &mut cancel).await;
                if !valid() {
                    add(&mut issues, "request_failed");
                }
                unverified_cache |= !m.cache_verified();
                rounds.push(m.round(target));
            }
        }
        cases.push(case(target, rounds, issues, report["synthetic"] == true));
    }
    for (code, setting) in [("cache_enabled", "cache"), ("thinking_enabled", "thinking")] {
        if cases
            .iter()
            .any(|c| c["issues"].as_array().unwrap().iter().any(|s| s == code))
        {
            report["settings"][setting] = json!("on");
            add(&mut base, code);
        }
    }
    if unverified_cache && report["settings"]["cache"] != "on" {
        report["settings"]["cache"] = json!("unknown");
        add(&mut base, "unknown_settings");
    }
    let after = host.metrics.model_status();
    if before.requests_in_flight != 0
        || after.requests_in_flight > 1
        || before.requests_total != after.requests_total
    {
        report["settings"]["custom"] = json!(true);
        add(&mut base, "custom");
    }
    let samples = host
        .metrics
        .recent_samples(15)
        .into_iter()
        .filter(|s| {
            s.ts_ms > start && !s.gpus.is_empty() && s.gpus.len() == run.hardware.gpus.len()
        })
        .filter_map(|s| s.gpus.iter().map(|g| g.vram_used_mib).sum::<Option<u64>>())
        .collect::<Vec<_>>();
    let peak = samples.iter().max();
    report["vram"] = json!({"scope":if peak.is_some(){"all_devices_used_sum"}else{"unavailable"},"peak_mib":peak,"interval_ms":peak.map(|_|host.metrics.interval().as_millis()),"samples":peak.map(|_|samples.len())});
    if host.metrics.interval() != interval || metrics::now_ms() - start > 900_000 {
        report["vram"] =
            json!({"scope":"unavailable","peak_mib":null,"interval_ms":null,"samples":null});
    }
    if report["vram"]["peak_mib"].is_null() && !run.hardware.gpus.is_empty() {
        add(&mut base, "missing_metadata");
    }
    for c in &mut cases {
        let issues = c["issues"].as_array_mut().unwrap();
        for code in &base {
            if !issues.iter().any(|s| s == code) {
                issues.push(json!(code));
            }
        }
        if !issues.is_empty() {
            c["comparable"] = json!(false);
        }
    }
    report["cases"] = json!(cases);
    report
}

#[cfg(test)]
mod adopted_tests;
#[cfg(test)]
mod tests;
