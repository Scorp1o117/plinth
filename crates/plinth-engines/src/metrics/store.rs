//! The history on disk: `<library>/metrics/requests-YYYY-MM-DD.jsonl` (one line per gateway
//! request) and `samples-YYYY-MM-DD.jsonl` (one line per minute of live samples), UTC days.
//!
//! **Why daily JSONL files and not SQLite.** The volume is tiny (a request line is about 400 bytes,
//! a minute row about 300; 30 days of heavy use is a few tens of MB), so an index buys nothing and a
//! scan of the days in range takes milliseconds. JSONL needs no native dependency (`rusqlite` with
//! `bundled` compiles SQLite's C source with the project's static-CRT MSVC setup), appends are
//! crash-safe (a torn last line is skipped when reading), other processes (the CLI) can read while
//! the app writes, retention is deleting a file, and the files are readable in a diagnostics export.
//! The query API hides the format, so a switch to SQLite later touches only this file.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::de::DeserializeOwned;
use serde::Serialize;

use super::types::*;
use crate::error::{Error, IoContext, Result};
use crate::library::{civil_from_days, days_from_civil};

pub const DAY_MS: i64 = 86_400_000;
pub const DEFAULT_RETENTION_DAYS: u32 = 30;
/// How long earlier model loads took (for the loading progress estimate).
pub const LOADS_FILE: &str = "loads.jsonl";

pub fn day_of(ts_ms: i64) -> i64 {
    ts_ms.div_euclid(DAY_MS)
}

fn file_name(kind: &str, day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{kind}-{y:04}-{m:02}-{d:02}.jsonl")
}

/// `requests-2026-12-06.jsonl` -> (kind, day number)
fn parse_file_name(name: &str) -> Option<(&str, i64)> {
    let stem = name.strip_suffix(".jsonl")?;
    let (kind, date) = stem.split_once('-')?;
    let mut it = date.split('-');
    let (y, m, d) = (it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.parse().ok()?);
    if it.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some((kind, days_from_civil(y, m, d)))
}

struct Appender {
    day: i64,
    file: File,
}

pub struct Store {
    dir: PathBuf,
    retention_days: u32,
    requests: Mutex<Option<Appender>>,
    samples: Mutex<Option<Appender>>,
}

impl Store {
    /// Opens (and creates) the folder and deletes files older than the retention.
    pub fn open(dir: impl Into<PathBuf>, retention_days: u32, now_ms: i64) -> Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir).at(&dir)?;
        let s = Self { dir, retention_days: retention_days.max(1), requests: Mutex::new(None), samples: Mutex::new(None) };
        s.prune(now_ms);
        Ok(s)
    }

    /// For reading only (the CLI while the app writes): creates nothing and deletes nothing.
    pub fn reader(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), retention_days: DEFAULT_RETENTION_DAYS, requests: Mutex::new(None), samples: Mutex::new(None) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn retention_days(&self) -> u32 {
        self.retention_days
    }

    /// Deletes day files that are older than the retention (today and the previous
    /// `retention_days - 1` days are kept). Returns how many files were removed.
    pub fn prune(&self, now_ms: i64) -> usize {
        let oldest_kept = day_of(now_ms) - self.retention_days as i64 + 1;
        let mut removed = 0;
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return 0 };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some((_, day)) = parse_file_name(&name) {
                if day < oldest_kept && std::fs::remove_file(e.path()).is_ok() {
                    removed += 1;
                }
            }
        }
        removed
    }

    fn append<T: Serialize>(&self, slot: &Mutex<Option<Appender>>, kind: &str, ts_ms: i64, v: &T) -> Result<()> {
        let day = day_of(ts_ms);
        let mut g = slot.lock().unwrap();
        if g.as_ref().is_none_or(|a| a.day != day) {
            let p = self.dir.join(file_name(kind, day));
            let file = OpenOptions::new().create(true).append(true).open(&p).at(&p)?;
            *g = Some(Appender { day, file });
        }
        let a = g.as_mut().unwrap();
        let mut line = serde_json::to_vec(v).map_err(|source| Error::Json { path: self.dir.clone(), source })?;
        line.push(b'\n');
        // one write call per line keeps lines whole even when a reader looks at the same moment
        a.file.write_all(&line).at(self.dir.join(file_name(kind, day)))
    }

    pub fn append_request(&self, r: &RequestRecord) -> Result<()> {
        self.append(&self.requests, "requests", r.ts_ms, r)
    }

    pub fn append_sample_row(&self, r: &SampleRow) -> Result<()> {
        self.append(&self.samples, "samples", r.ts_ms, r)
    }

    fn read<T: DeserializeOwned>(&self, kind: &str, from_ms: i64, to_ms: i64, ts: impl Fn(&T) -> i64) -> Vec<T> {
        let mut out = Vec::new();
        for day in day_of(from_ms)..=day_of(to_ms.max(from_ms)) {
            let Ok(f) = File::open(self.dir.join(file_name(kind, day))) else { continue };
            for line in BufReader::new(f).lines().map_while(std::result::Result::ok) {
                if let Ok(v) = serde_json::from_str::<T>(&line) {
                    let t = ts(&v);
                    if t >= from_ms && t < to_ms {
                        out.push(v);
                    }
                }
            }
        }
        out.sort_by_key(|v| ts(v));
        out
    }

    /// Requests with `from_ms <= ts_ms < to_ms`, oldest first.
    pub fn read_requests(&self, from_ms: i64, to_ms: i64) -> Vec<RequestRecord> {
        self.read("requests", from_ms, to_ms, |r: &RequestRecord| r.ts_ms)
    }

    /// Minute rows with `from_ms <= ts_ms < to_ms`, oldest first.
    pub fn read_sample_rows(&self, from_ms: i64, to_ms: i64) -> Vec<SampleRow> {
        self.read("samples", from_ms, to_ms, |r: &SampleRow| r.ts_ms)
    }

    /// Remembers how long a model took to load (`loads.jsonl`: about 100 bytes a load; the file is cut to the
    /// newest 100 lines when it passes 32 KB). Not part of the day files, so retention does not touch it.
    pub fn append_load(&self, r: &LoadRecord) -> Result<()> {
        let p = self.dir.join(LOADS_FILE);
        let mut line = serde_json::to_vec(r).map_err(|source| Error::Json { path: p.clone(), source })?;
        line.push(b'\n');
        let mut f = OpenOptions::new().create(true).append(true).open(&p).at(&p)?;
        f.write_all(&line).at(&p)?;
        if f.metadata().map(|m| m.len() > 32 * 1024).unwrap_or(false) {
            let keep: Vec<LoadRecord> = self.read_loads().into_iter().rev().take(100).collect::<Vec<_>>().into_iter().rev().collect();
            let mut out = Vec::new();
            for k in keep {
                out.extend(serde_json::to_vec(&k).unwrap_or_default());
                out.push(b'\n');
            }
            std::fs::write(&p, out).at(&p)?;
        }
        Ok(())
    }

    /// Earlier loads, oldest first. Lines that cannot be read are skipped.
    pub fn read_loads(&self) -> Vec<LoadRecord> {
        let Ok(f) = File::open(self.dir.join(LOADS_FILE)) else { return Vec::new() };
        BufReader::new(f).lines().map_while(std::result::Result::ok).filter_map(|l| serde_json::from_str(&l).ok()).collect()
    }

    /// Bytes the history uses.
    pub fn disk_bytes(&self) -> u64 {
        std::fs::read_dir(&self.dir)
            .map(|rd| rd.flatten().filter(|e| parse_file_name(&e.file_name().to_string_lossy()).is_some()).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum())
            .unwrap_or(0)
    }
}

// ---------------------------------------------------------------------------------------------
// aggregation

/// Start of the bucket that contains `ts_ms`. `offset_ms` is the local time zone's offset from UTC
/// so that day buckets start at local midnight (for example +8 h = 28 800 000).
pub fn bucket_start(ts_ms: i64, bucket: Bucket, offset_ms: i64) -> i64 {
    let b = bucket.millis();
    (ts_ms + offset_ms).div_euclid(b) * b - offset_ms
}

fn avg(sum: f64, n: u64) -> Option<f64> {
    (n > 0).then(|| sum / n as f64)
}

/// Groups requests per bucket (counts, tokens, average times and speeds, p95 total time).
pub fn aggregate_requests(reqs: &[RequestRecord], bucket: Bucket, offset_ms: i64) -> Vec<RequestBucket> {
    #[derive(Default)]
    struct Acc {
        b: RequestBucket,
        totals: Vec<u64>,
        total_sum: f64,
        ttft: (f64, u64),
        prefill: (f64, u64),
        decode: (f64, u64),
    }
    let mut map: BTreeMap<i64, Acc> = BTreeMap::new();
    for r in reqs {
        let k = bucket_start(r.ts_ms, bucket, offset_ms);
        let a = map.entry(k).or_default();
        a.b.requests += 1;
        a.b.errors += r.is_error() as u64;
        a.b.cancelled += (r.result == RequestResult::Cancelled) as u64;
        a.b.remote_requests += r.remote as u64;
        a.b.prompt_tokens += r.prompt_tokens.unwrap_or(0);
        a.b.completion_tokens += r.completion_tokens.unwrap_or(0);
        a.b.estimated_requests += r.tokens_estimated as u64;
        a.totals.push(r.total_ms);
        a.total_sum += r.total_ms as f64;
        if let Some(t) = r.ttft_ms {
            a.ttft = (a.ttft.0 + t as f64, a.ttft.1 + 1);
        }
        if let Some(t) = r.prefill_tps {
            a.prefill = (a.prefill.0 + t, a.prefill.1 + 1);
        }
        if let Some(t) = r.decode_tps {
            a.decode = (a.decode.0 + t, a.decode.1 + 1);
        }
    }
    map.into_iter()
        .map(|(ts, mut a)| {
            a.totals.sort_unstable();
            let p95 = a.totals.get(((a.totals.len() as f64 * 0.95).ceil() as usize).saturating_sub(1)).copied();
            RequestBucket {
                ts_ms: ts,
                avg_total_ms: avg(a.total_sum, a.b.requests),
                avg_ttft_ms: avg(a.ttft.0, a.ttft.1),
                avg_prefill_tps: avg(a.prefill.0, a.prefill.1),
                avg_decode_tps: avg(a.decode.0, a.decode.1),
                p95_total_ms: p95,
                ..a.b
            }
        })
        .collect()
}

fn wavg(a: Option<f64>, wa: u32, b: Option<f64>, wb: u32) -> Option<f64> {
    match (a, b) {
        (Some(x), Some(y)) => Some((x * wa as f64 + y * wb as f64) / (wa + wb).max(1) as f64),
        (x, None) => x,
        (None, y) => y,
    }
}

fn fmax(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, None) => x,
        (None, y) => y,
    }
}

fn activity(s: ModelState) -> u8 {
    match s {
        ModelState::Idle => 0,
        ModelState::Ready => 1,
        ModelState::Loading => 2,
        ModelState::Generating => 3,
        ModelState::Error => 4,
    }
}

/// Merges `b` into `a` (rows of the same or of finer buckets), weighting averages by sample count.
pub fn merge_rows(a: &mut SampleRow, b: &SampleRow) {
    let (wa, wb) = (a.n, b.n);
    a.ram_used_mib_avg = wavg(a.ram_used_mib_avg, wa, b.ram_used_mib_avg, wb);
    a.ram_used_mib_max = fmax(a.ram_used_mib_max, b.ram_used_mib_max);
    a.ram_total_mib = b.ram_total_mib.or(a.ram_total_mib);
    a.engine_rss_mib_avg = wavg(a.engine_rss_mib_avg, wa, b.engine_rss_mib_avg, wb);
    a.engine_rss_mib_max = fmax(a.engine_rss_mib_max, b.engine_rss_mib_max);
    a.engine_cpu_percent_avg = wavg(a.engine_cpu_percent_avg, wa, b.engine_cpu_percent_avg, wb);
    a.plinth_cpu_percent_avg = wavg(a.plinth_cpu_percent_avg, wa, b.plinth_cpu_percent_avg, wb);
    for g in &b.gpus {
        match a.gpus.iter_mut().find(|x| x.index == g.index) {
            Some(x) => {
                x.name = g.name.clone();
                x.vram_used_mib_avg = wavg(x.vram_used_mib_avg, wa, g.vram_used_mib_avg, wb);
                x.vram_used_mib_max = fmax(x.vram_used_mib_max, g.vram_used_mib_max);
                x.vram_total_mib = g.vram_total_mib.or(x.vram_total_mib);
                x.gpu_util_percent_avg = wavg(x.gpu_util_percent_avg, wa, g.gpu_util_percent_avg, wb);
                x.gpu_util_percent_max = fmax(x.gpu_util_percent_max, g.gpu_util_percent_max);
                x.mem_util_percent_avg = wavg(x.mem_util_percent_avg, wa, g.mem_util_percent_avg, wb);
                x.temperature_c_max = fmax(x.temperature_c_max, g.temperature_c_max);
                x.power_w_avg = wavg(x.power_w_avg, wa, g.power_w_avg, wb);
                x.power_w_max = fmax(x.power_w_max, g.power_w_max);
            }
            None => a.gpus.push(g.clone()),
        }
    }
    a.gpus.sort_by_key(|g| g.index);
    a.generating_samples += b.generating_samples;
    if activity(b.model_state) >= activity(a.model_state) {
        a.model_state = b.model_state;
    }
    a.n += b.n;
}

/// Groups minute rows into hours or days (or keeps minutes).
pub fn aggregate_samples(rows: &[SampleRow], bucket: Bucket, offset_ms: i64) -> Vec<SampleRow> {
    let mut map: BTreeMap<i64, SampleRow> = BTreeMap::new();
    for r in rows {
        let k = bucket_start(r.ts_ms, bucket, offset_ms);
        match map.get_mut(&k) {
            Some(a) => merge_rows(a, r),
            None => {
                let mut first = r.clone();
                first.ts_ms = k;
                map.insert(k, first);
            }
        }
    }
    map.into_values().collect()
}

// ---------------------------------------------------------------------------------------------
// CSV

/// One CSV field. Text that a spreadsheet would run as a formula gets a leading `'`.
fn text(s: &str) -> String {
    let mut v = s.to_string();
    if v.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        v.insert(0, '\'');
    }
    if v.contains([',', '"', '\n', '\r']) {
        v = format!("\"{}\"", v.replace('"', "\"\""));
    }
    v
}

fn num<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or(String::new(), |x| x.to_string())
}

fn f1(v: Option<f64>) -> String {
    v.map_or(String::new(), |x| format!("{x:.1}"))
}

pub const REQUEST_CSV_HEADER: &str = "time_utc,client,remote,model,requested_model,engine,method,path,stream,translated,prompt_tokens,completion_tokens,cached_tokens,tokens_estimated,ttft_ms,ttft_source,prefill_tps,decode_tps,speed_source,total_ms,status,error,client_aborted,result";

pub fn requests_to_csv(reqs: &[RequestRecord]) -> String {
    let mut out = String::with_capacity(reqs.len() * 160 + 256);
    out.push_str(REQUEST_CSV_HEADER);
    out.push('\n');
    for r in reqs {
        let fields = [
            text(&r.time),
            text(&r.client),
            r.remote.to_string(),
            text(r.model.as_deref().unwrap_or("")),
            text(r.requested_model.as_deref().unwrap_or("")),
            text(r.engine.as_deref().unwrap_or("")),
            text(&r.method),
            text(&r.path),
            r.stream.to_string(),
            r.translated.to_string(),
            num(r.prompt_tokens),
            num(r.completion_tokens),
            num(r.cached_tokens),
            r.tokens_estimated.to_string(),
            num(r.ttft_ms),
            text(r.ttft_source.as_deref().unwrap_or("")),
            f1(r.prefill_tps),
            f1(r.decode_tps),
            text(r.speed_source.as_deref().unwrap_or("")),
            r.total_ms.to_string(),
            r.status.to_string(),
            text(r.error.as_deref().unwrap_or("")),
            r.client_aborted.to_string(),
            serde_json::to_value(r.result).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default(),
        ];
        out.push_str(&fields.join(","));
        out.push('\n');
    }
    out
}

pub fn request_buckets_to_csv(rows: &[RequestBucket], bucket: Bucket) -> String {
    let mut out = format!("{}_start_utc,requests,errors,cancelled,remote_requests,prompt_tokens,completion_tokens,estimated_requests,avg_total_ms,p95_total_ms,avg_ttft_ms,avg_prefill_tps,avg_decode_tps\n", bucket.as_str());
    for r in rows {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
            crate::library::utc_iso(ms_to_time(r.ts_ms)),
            r.requests,
            r.errors,
            r.cancelled,
            r.remote_requests,
            r.prompt_tokens,
            r.completion_tokens,
            r.estimated_requests,
            f1(r.avg_total_ms),
            num(r.p95_total_ms),
            f1(r.avg_ttft_ms),
            f1(r.avg_prefill_tps),
            f1(r.avg_decode_tps)
        ));
    }
    out
}

pub fn ms_to_time(ms: i64) -> std::time::SystemTime {
    if ms >= 0 {
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms as u64)
    } else {
        std::time::UNIX_EPOCH - std::time::Duration::from_millis(ms.unsigned_abs())
    }
}

/// Sample rows as CSV: one line per row, GPU columns repeated per GPU (`gpu0_...`, `gpu1_...`).
pub fn samples_to_csv(rows: &[SampleRow]) -> String {
    let ngpu = rows.iter().map(|r| r.gpus.iter().map(|g| g.index + 1).max().unwrap_or(0)).max().unwrap_or(0);
    let mut head = String::from("time_utc,samples,model_state,generating_samples,ram_used_mib_avg,ram_used_mib_max,ram_total_mib,engine_rss_mib_avg,engine_rss_mib_max,engine_cpu_percent_avg,plinth_cpu_percent_avg");
    for i in 0..ngpu {
        for c in ["vram_used_mib_avg", "vram_used_mib_max", "vram_total_mib", "gpu_util_percent_avg", "gpu_util_percent_max", "mem_util_percent_avg", "temperature_c_max", "power_w_avg", "power_w_max"] {
            head.push_str(&format!(",gpu{i}_{c}"));
        }
    }
    head.push('\n');
    let mut out = head;
    for r in rows {
        let state = serde_json::to_value(r.model_state).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{},{}",
            crate::library::utc_iso(ms_to_time(r.ts_ms)),
            r.n,
            state,
            r.generating_samples,
            f1(r.ram_used_mib_avg),
            f1(r.ram_used_mib_max),
            f1(r.ram_total_mib),
            f1(r.engine_rss_mib_avg),
            f1(r.engine_rss_mib_max),
            f1(r.engine_cpu_percent_avg),
            f1(r.plinth_cpu_percent_avg)
        ));
        for i in 0..ngpu {
            match r.gpus.iter().find(|g| g.index == i) {
                Some(g) => out.push_str(&format!(
                    ",{},{},{},{},{},{},{},{},{}",
                    f1(g.vram_used_mib_avg),
                    f1(g.vram_used_mib_max),
                    f1(g.vram_total_mib),
                    f1(g.gpu_util_percent_avg),
                    f1(g.gpu_util_percent_max),
                    f1(g.mem_util_percent_avg),
                    f1(g.temperature_c_max),
                    f1(g.power_w_avg),
                    f1(g.power_w_max)
                )),
                None => out.push_str(",,,,,,,,,"),
            }
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(ts: i64, status: u16, total: u64) -> RequestRecord {
        RequestRecord { ts_ms: ts, time: crate::library::utc_iso(ms_to_time(ts)), status, total_ms: total, prompt_tokens: Some(10), completion_tokens: Some(5), decode_tps: Some(50.0), path: "/v1/chat/completions".into(), ..Default::default() }
    }

    const D2026_12_06: i64 = 1_796_515_200_000; // 2026-12-06T00:00:00Z

    #[test]
    fn file_names_round_trip_and_odd_names_are_ignored() {
        assert_eq!(file_name("requests", day_of(D2026_12_06)), "requests-2026-12-06.jsonl");
        assert_eq!(parse_file_name("samples-2026-12-06.jsonl"), Some(("samples", day_of(D2026_12_06))));
        assert_eq!(parse_file_name("requests-2026-13-06.jsonl"), None);
        assert_eq!(parse_file_name("notes.txt"), None);
        assert_eq!(parse_file_name("requests-2026-12-06.jsonl.bak"), None);
    }

    #[test]
    fn append_read_range_and_prune_by_retention() {
        let d = tempfile::tempdir().unwrap();
        let now = D2026_12_06 + 3_600_000;
        let s = Store::open(d.path().join("metrics"), 30, now).unwrap();
        // 40 days of one request each; only the last 30 days (today included) may survive a prune
        for i in 0..40 {
            s.append_request(&req(now - i * DAY_MS, 200, 100)).unwrap();
            s.append_sample_row(&SampleRow { ts_ms: now - i * DAY_MS, n: 60, ..Default::default() }).unwrap();
        }
        assert_eq!(s.read_requests(now - 100 * DAY_MS, now + 1).len(), 40);
        let removed = s.prune(now);
        assert_eq!(removed, 20, "10 old request files and 10 old sample files");
        let left = s.read_requests(now - 100 * DAY_MS, now + 1);
        assert_eq!(left.len(), 30);
        assert_eq!(day_of(left[0].ts_ms), day_of(now) - 29);
        // a range inside one day, half-open
        assert_eq!(s.read_requests(now - 1000, now + 1).len(), 1);
        assert_eq!(s.read_requests(now - 1000, now).len(), 0);
        // a torn last line (writer killed mid-write) is skipped, earlier lines survive
        let p = d.path().join("metrics").join(file_name("requests", day_of(now)));
        std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"{\"ts_ms\": 12").unwrap();
        assert_eq!(s.read_requests(now - 1000, now + 1).len(), 1);
        // pruning happens on open as well
        let again = Store::open(d.path().join("metrics"), 10, now).unwrap();
        assert_eq!(again.read_requests(now - 100 * DAY_MS, now + 1).len(), 10);
        assert!(again.disk_bytes() > 0);
    }

    #[test]
    fn requests_group_per_bucket_with_p95() {
        let t0 = D2026_12_06;
        let mut v: Vec<_> = (0..20).map(|i| req(t0 + i * 1000, 200, 100 + i as u64)).collect();
        v.push(req(t0 + 61_000, 500, 900));
        v.push(RequestRecord { remote: true, tokens_estimated: true, prefill_tps: Some(200.0), ..req(t0 + 3_600_000 + 5, 200, 10) });
        let min = aggregate_requests(&v, Bucket::Minute, 0);
        assert_eq!(min.len(), 3);
        assert_eq!((min[0].requests, min[0].errors, min[0].prompt_tokens, min[0].completion_tokens), (20, 0, 200, 100));
        assert_eq!(min[0].p95_total_ms, Some(118));
        assert_eq!((min[1].requests, min[1].errors), (1, 1));
        let hour = aggregate_requests(&v, Bucket::Hour, 0);
        assert_eq!(hour.len(), 2);
        assert_eq!(hour[0].requests, 21);
        assert_eq!((hour[1].remote_requests, hour[1].estimated_requests, hour[1].avg_prefill_tps), (1, 1, Some(200.0)));
        // a UTC+8 day starts at 16:00 UTC the day before
        let day = aggregate_requests(&[req(t0 + 15 * 3_600_000, 200, 1), req(t0 + 17 * 3_600_000, 200, 1)], Bucket::Day, 8 * 3_600_000);
        assert_eq!(day.len(), 2);
        assert_eq!((day[0].ts_ms, day[1].ts_ms), (t0 - 8 * 3_600_000, t0 + 16 * 3_600_000));
    }

    #[test]
    fn sample_rows_merge_with_weights() {
        let row = |ts: i64, v: f64, state| SampleRow {
            ts_ms: ts,
            n: 60,
            gpus: vec![GpuRow { index: 0, vram_used_mib_avg: Some(v), vram_used_mib_max: Some(v + 10.0), temperature_c_max: Some(v / 10.0), ..Default::default() }],
            ram_used_mib_avg: Some(v * 2.0),
            model_state: state,
            ..Default::default()
        };
        let rows = vec![row(D2026_12_06, 1000.0, ModelState::Ready), row(D2026_12_06 + 60_000, 3000.0, ModelState::Generating), row(D2026_12_06 + 3_600_000, 500.0, ModelState::Idle)];
        let h = aggregate_samples(&rows, Bucket::Hour, 0);
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].n, 120);
        assert_eq!(h[0].gpus[0].vram_used_mib_avg, Some(2000.0));
        assert_eq!(h[0].gpus[0].vram_used_mib_max, Some(3010.0));
        assert_eq!(h[0].gpus[0].temperature_c_max, Some(300.0));
        assert_eq!(h[0].ram_used_mib_avg, Some(4000.0));
        assert_eq!(h[0].model_state, ModelState::Generating);
        assert_eq!(aggregate_samples(&rows, Bucket::Minute, 0).len(), 3);
    }

    #[test]
    fn csv_is_escaped_and_formula_safe() {
        let mut r = req(D2026_12_06, 200, 12);
        r.requested_model = Some("=cmd|' /C calc'!A0".into());
        r.model = Some("a,\"b\"".into());
        r.error = Some("line1\nline2".into());
        let csv = requests_to_csv(&[r]);
        let mut lines = csv.splitn(2, '\n');
        assert_eq!(lines.next().unwrap(), REQUEST_CSV_HEADER);
        let body = lines.next().unwrap();
        assert!(body.starts_with("2026-12-06T00:00:00.000Z,"));
        assert!(body.contains(",'=cmd|' /C calc'!A0,"), "{body}");
        assert!(body.contains("\"a,\"\"b\"\"\""), "{body}");
        assert!(body.contains("\"line1\nline2\""), "{body}");
        let sc = samples_to_csv(&[SampleRow { ts_ms: D2026_12_06, n: 3, gpus: vec![GpuRow { index: 1, vram_used_mib_avg: Some(5.0), ..Default::default() }], ..Default::default() }]);
        let head = sc.lines().next().unwrap();
        assert!(head.contains("gpu0_vram_used_mib_avg") && head.contains("gpu1_power_w_max"));
        let row = sc.lines().nth(1).unwrap();
        assert_eq!(row.split(',').count(), head.split(',').count());
    }
}
