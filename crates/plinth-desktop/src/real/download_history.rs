//! Per-library model transfers. Persist only identity, numeric progress and coded outcomes.
//! A start checkpoint becomes an interrupted row if no live attempt claims it after restart.
use super::state::{now_ms, App, PlanRec, RunRec};
use serde_json::{json, Value};
use std::{fs, io, path::Path, sync::Mutex};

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
    match fs::read(root.join(FILE)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e),
    }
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
    let _guard = IO.lock().unwrap();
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
    let runs = app.runs.lock().unwrap();
    let _guard = IO.lock().unwrap();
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
        if let Some(a) = r["attempts"].as_array_mut().and_then(|v| v.last_mut()) {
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
