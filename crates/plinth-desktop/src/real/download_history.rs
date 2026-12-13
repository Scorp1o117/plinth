//! Per-library model transfers. Persist only identity, numeric progress and coded outcomes.
//! A start checkpoint becomes an interrupted row if no live attempt claims it after restart.
use super::state::{now_ms, App, PlanRec, RunRec};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Write},
    path::Path,
    sync::Mutex,
};

static IO: Mutex<()> = Mutex::new(());
const FILE: &str = ".plinth-download-history.json";
const MONTH: u64 = 30 * 86_400_000;

pub fn manifest(plan: &PlanRec) -> String {
    plinth_core::hash::sha256_bytes(
        &serde_json::to_vec(&(
            &plan.repo,
            &plan.revision,
            &plan.file_label,
            &plan.files,
            &plan.engine,
            &plan.json["source_authority"],
            if plan.json["revision"].is_null() {
                &plan.json["smart_source_commit"]
            } else {
                &Value::Null
            },
        ))
        .unwrap(),
    )
}

fn read(root: &Path) -> io::Result<Vec<Value>> {
    let path = root.join(FILE);
    let bytes = match fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() => fs::read(&path)?,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Not a history file",
            ))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    let mut damaged = false;
    let mut rows = serde_json::from_slice::<Vec<Value>>(&bytes).unwrap_or_else(|_| {
        damaged = true;
        // A truncated array can still have complete entries. Never guess the
        // boundaries of a broken object or interpret its children as rows.
        let mut rows = Vec::new();
        if let Some(mut tail) = bytes.trim_ascii_start().strip_prefix(b"[") {
            loop {
                let mut stream = serde_json::Deserializer::from_slice(tail).into_iter::<Value>();
                let Some(Ok(row)) = stream.next() else { break };
                rows.push(row);
                let Some(rest) = tail[stream.byte_offset()..]
                    .trim_ascii_start()
                    .strip_prefix(b",")
                else {
                    break;
                };
                tail = rest;
            }
        }
        rows
    });
    rows.retain_mut(|r| {
        if r["id"].as_str().is_none_or(str::is_empty) || !r["outcome"].is_string() {
            damaged = true;
            return false;
        }
        if let Some(attempts) = r["attempts"].as_array_mut() {
            let n = attempts.len();
            attempts.retain(Value::is_object);
            damaged |= attempts.len() != n;
        } else if !r["attempts"].is_null() {
            damaged = true;
            r["attempts"] = json!([]);
        }
        true
    });
    if damaged {
        // Keep a unique, durable byte-for-byte copy before replacing anything.
        let mut backup = tempfile::Builder::new()
            .prefix(".plinth-download-history.corrupt-")
            .suffix(".bak")
            .tempfile_in(root)?;
        backup.write_all(&bytes)?;
        backup.as_file().sync_all()?;
        backup.keep().map_err(|e| e.error)?;
        save(root, &rows)?;
    }
    Ok(rows)
}

fn save(root: &Path, rows: &[Value]) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer(&mut temp, rows)?;
    temp.as_file().sync_all()?;
    temp.persist(root.join(FILE)).map_err(|e| e.error)?;
    Ok(())
}

fn prune(rows: &mut Vec<Value>, now: u64) {
    rows.sort_by_key(|v| std::cmp::Reverse(v["ended_ms"].as_u64().unwrap_or_default()));
    let mut terminal = 0;
    rows.retain(|r| {
        if r["outcome"] == "active" {
            return true;
        }
        if now.saturating_sub(r["ended_ms"].as_u64().unwrap_or_default()) > MONTH {
            return false;
        }
        terminal += 1;
        terminal <= 200
    });
}

pub fn checkpoint(r: &RunRec, event: &Value) -> io::Result<()> {
    let p = &r.plan;
    if p["manifest"].is_null() {
        return Ok(());
    }
    let _guard = IO.lock().unwrap_or_else(|e| e.into_inner());
    let mut rows = read(&r.library_root)?;
    let dl = r.json()["steps"]["download"].clone();
    let outcome = match event["state"].as_str() {
        Some("cancelled") => "cancelled",
        Some("error")
            if r.mode == "prepare_and_start"
                && matches!(event["step"].as_str(), Some("convert" | "launch")) =>
        {
            "startup_failed"
        }
        Some("error") => "failed",
        _ if event["finished"] == true => "done",
        _ => "active",
    };
    let id = &p["download_id"];
    let mut attempts = rows
        .iter()
        .find(|x| x["id"] == *id)
        .and_then(|x| x["attempts"].as_array())
        .cloned()
        .unwrap_or_default();
    let attempt = format!("{}-{}", r.started_ms, r.task_id);
    attempts.retain(|x| x["id"] != attempt);
    let now = now_ms();
    attempts.push(
        json!({"id": attempt, "started_ms":r.started_ms, "ended_ms":now,
        "outcome":outcome,"step":event["step"],"code":event["error"]["code"]}),
    );
    if attempts.len() > 200 {
        attempts.remove(0);
    }
    rows.retain(|x| x["id"] != *id);
    rows.push(json!({
        "id":id, "attempts":attempts, "attempt_id":attempt, "manifest":p["manifest"],
        "repo":r.repo,"file":p["file"],"quant":p["quant"],"engine":r.engine,
        "revision":p["revision"],"smart_source_commit":p["smart_source_commit"],
        "authority":p["source_authority"], "mode":r.mode, "outcome":outcome,
        "started_ms":r.started_ms,"ended_ms":now,"bytes_done":dl["bytes_done"],
        "bytes_total":dl["bytes_total"],"pct":dl["pct"],"phase":dl["phase"],
        "error": if event["state"]=="error" {json!({"code":event["error"]["code"],"step":event["step"],"params":{}})} else {Value::Null}
    }));
    prune(&mut rows, now);
    save(&r.library_root, &rows)
}

pub fn recent(app: &App, root: &Path, clear: bool) -> io::Result<Vec<Value>> {
    let runs = app.runs.lock().unwrap_or_else(|e| e.into_inner());
    let _guard = IO.lock().unwrap_or_else(|e| e.into_inner());
    let mut rows = read(root)?;
    let old = rows.len();
    let mut changed = false;
    for r in &mut rows {
        if r["outcome"] != "active" {
            continue;
        }
        if runs.values().any(|x| {
            x.library_root == root
                && x.plan["download_id"] == r["id"]
                && !x.ctl.done.load(std::sync::atomic::Ordering::SeqCst)
        }) {
            continue;
        }
        r["outcome"] = json!("interrupted");
        if !r["ended_ms"].is_u64() {
            r["ended_ms"] = json!(now_ms());
        }
        // A corrupt final attempt may have been removed. Never turn a
        // completed earlier attempt into an interruption.
        let current = r["attempt_id"].clone();
        if let Some(a) = r["attempts"]
            .as_array_mut()
            .and_then(|v| v.last_mut())
            .filter(|a| {
                a.is_object()
                    && a["outcome"] == "active"
                    && (current.is_null() || current == a["id"])
            })
        {
            a["outcome"] = json!("interrupted");
        }
        changed = true;
    }
    prune(&mut rows, now_ms());
    if clear {
        rows.retain(|r| r["outcome"] == "active");
    }
    if changed || rows.len() != old {
        save(root, &rows)?;
    }
    rows.retain(|r| r["outcome"] != "active");
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_attempt_does_not_poison_queries_or_rewrite_earlier_outcomes() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        // Keep the profile lock outside the library whose backup count we check.
        let profile = tempfile::tempdir().unwrap();
        let app = App::for_test(profile.path());
        let rows = json!([
            {"id":"old","outcome":"active","attempts":["old"]},
            {"id":"mixed","outcome":"active","attempts":[{"id":"first","outcome":"failed"},42]},
            {"id":"legacy","outcome":"done","ended_ms":now_ms()},
            {"id":"bad","outcome":"active","attempts":"invalid"}, false
        ]);
        fs::write(root.join(FILE), rows.to_string()).unwrap();
        for _ in 0..2 {
            let rows = recent(&app, root, false).unwrap();
            assert_eq!(rows.len(), 4);
            let find = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap();
            assert_eq!(find("old")["outcome"], "interrupted");
            assert_eq!(find("mixed")["attempts"][0]["outcome"], "failed");
            assert_eq!(find("legacy")["outcome"], "done");
            assert_eq!(find("bad")["attempts"], json!([]));
        }
        assert_eq!(fs::read_dir(root).unwrap().count(), 2);
        assert!(recent(&app, root, true).unwrap().is_empty());
    }

    #[test]
    fn retention_excludes_active_and_expires_old_rows() {
        let mut rows: Vec<_> = (0..250).map(|i| json!({"ended_ms": MONTH+i})).collect();
        rows.push(json!({"outcome":"active","ended_ms":1}));
        rows.push(json!({"ended_ms":1}));
        prune(&mut rows, MONTH + 300);
        assert_eq!(rows.len(), 201);
        assert_eq!(rows[199]["ended_ms"], MONTH + 50);
        assert_eq!(rows[200]["outcome"], "active");
    }
}
