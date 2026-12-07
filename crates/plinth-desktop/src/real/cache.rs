//! Cache cleanup: what could be deleted, how much space that really gives back, and the deletion after a confirm.
//!
//! Two kinds of leftovers:
//! * blobs in the content store that no model references any more (plinth-core's `gc`), and
//! * derived folders (`derived/<engine>/<name>`) that are unfinished (`*.partial`) or carry no readable build stamp.
//!
//! A file that is also hard-linked from somewhere else (an imported model folder, another library) gives no space back
//! when its store link is removed, so only files with a link count of 1 count as reclaimable. Nothing is deleted without
//! `confirm: true`, and nothing while a download, conversion or engine install is running.

use super::state::App;
use plinth_core::msg::Code;
use plinth_core::cas::GcKind;
use plinth_runtime::{link_count, Library};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc},
};

/// Bytes a deletion of `path` (a file or a folder) would give back: files nobody else links to.
pub fn reclaimable(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(md) = std::fs::symlink_metadata(&p) else { continue };
        if md.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&p) {
                stack.extend(rd.flatten().map(|e| e.path()));
            }
        } else if link_count(&p) == Some(1) {
            total += md.len();
        }
    }
    total
}

fn kind_name(k: &GcKind) -> &'static str {
    match k {
        GcKind::Unreferenced => "unreferenced",
        GcKind::Untracked => "untracked",
        GcKind::TmpLeftover => "tmp",
    }
}

/// Derived folders that are not usable: unfinished conversions and folders without a readable stamp.
pub fn stale_derived(root: &Path) -> Vec<(PathBuf, &'static str)> {
    let mut out = vec![];
    let Ok(engines) = std::fs::read_dir(root.join("derived")) else { return out };
    for eng in engines.flatten() {
        if !eng.path().is_dir() {
            continue;
        }
        let Ok(items) = std::fs::read_dir(eng.path()) else { continue };
        for it in items.flatten() {
            let p = it.path();
            if !p.is_dir() {
                continue;
            }
            let name = it.file_name().to_string_lossy().to_string();
            if name.ends_with(".partial") {
                out.push((p, "partial"));
            } else {
                let stamp = p.join("build_stamp.json");
                let ok = std::fs::read_to_string(&stamp).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).is_some();
                if !ok {
                    out.push((p, "no_stamp"));
                }
            }
        }
    }
    out
}

/// True while any task (download, prepare, engine install) is still running.
pub fn busy(app: &App) -> bool {
    app.tasks.lock().unwrap().values().any(|c| !c.done.load(Ordering::SeqCst))
}

fn disk_of(root: &Path) -> String {
    root.to_string_lossy().chars().next().map(|c| format!("{}:", c.to_ascii_uppercase())).unwrap_or_default()
}

pub async fn scan(app: &Arc<App>) -> Result<Value, String> {
    let root = app.library_root().await;
    let hw = app.refresh_hardware().await;
    let free = super::hw::free_bytes_for(&hw, &root);
    let is_busy = busy(app);
    tokio::task::spawn_blocking(move || scan_blocking(&root, free, is_busy)).await.map_err(|e| e.to_string())?
}

pub fn scan_blocking(root: &Path, free: Option<u64>, is_busy: bool) -> Result<Value, String> {
    if !root.join("store").exists() && !root.join("derived").exists() {
        return Ok(json!({ "root": root.to_string_lossy(), "disk": disk_of(root), "free_bytes": free, "busy": is_busy, "reclaim_bytes": 0, "blobs": { "count": 0, "reclaim_bytes": 0, "items": [] }, "derived": { "count": 0, "reclaim_bytes": 0, "items": [] } }));
    }
    let lib = Library::open(root).map_err(|e| super::errors::from_runtime(&e).plain())?;
    let mut cas = lib.open_cas().map_err(|e| super::errors::from_runtime(&e).plain())?;
    let rep = cas.gc(false).map_err(|e| super::errors::err(Code::CacheScanFailed, &[("detail", json!(e.to_string()))]))?;
    let mut blobs: Vec<Value> = rep
        .items
        .iter()
        .map(|i| {
            let r = reclaimable(&i.path);
            json!({ "kind": kind_name(&i.kind), "hash": i.hash, "path": i.path.to_string_lossy(), "size": i.size, "reclaim_bytes": r, "shared": r == 0 && i.size > 0 })
        })
        .collect();
    let blob_reclaim: u64 = blobs.iter().map(|b| b["reclaim_bytes"].as_u64().unwrap_or(0)).sum();
    let blob_count = blobs.len();
    blobs.sort_by_key(|b| std::cmp::Reverse(b["reclaim_bytes"].as_u64().unwrap_or(0)));
    blobs.truncate(30);
    let mut ders: Vec<Value> = stale_derived(root)
        .into_iter()
        .map(|(p, why)| {
            let size = super::guard::dir_bytes(&p);
            json!({ "path": p.to_string_lossy(), "reason": why, "size": size, "reclaim_bytes": reclaimable(&p) })
        })
        .collect();
    let der_reclaim: u64 = ders.iter().map(|b| b["reclaim_bytes"].as_u64().unwrap_or(0)).sum();
    let der_count = ders.len();
    ders.truncate(30);
    Ok(json!({
        "root": root.to_string_lossy(), "disk": disk_of(root), "free_bytes": free, "busy": is_busy,
        "reclaim_bytes": blob_reclaim + der_reclaim,
        "blobs": { "count": blob_count, "reclaim_bytes": blob_reclaim, "listed_bytes": rep.bytes, "items": blobs },
        "derived": { "count": der_count, "reclaim_bytes": der_reclaim, "items": ders },
    }))
}

/// Delete what `scan` lists. `confirm` must be true.
pub async fn clean(app: &Arc<App>, confirm: bool) -> Result<Value, String> {
    if !confirm {
        return Err(super::errors::err(Code::CacheNeedsConfirm, &[]));
    }
    if busy(app) {
        return Err(super::errors::err(Code::CacheBusy, &[]));
    }
    if app.instance.lock().unwrap().state == "starting" {
        return Err(super::errors::err(Code::CacheStarting, &[]));
    }
    let root = app.library_root().await;
    let before = scan(app).await?;
    let (r2, ) = (root.clone(),);
    let res = tokio::task::spawn_blocking(move || clean_blocking(&r2)).await.map_err(|e| e.to_string())??;
    let hw = app.refresh_hardware().await;
    let free = super::hw::free_bytes_for(&hw, &root);
    let mut out = res;
    out["before_reclaim_bytes"] = before["reclaim_bytes"].clone();
    out["free_bytes_after"] = json!(free);
    Ok(out)
}

/// Bytes that left the disk come out of the library's disk budget (`.budget.json`), so a cleanup gives the room back instead of
/// spending it for ever. `reclaimable` counts only files nobody links to any more, which is exactly what left the disk.
pub(crate) fn give_back(root: &Path, freed: u64) -> Result<(), String> {
    if freed == 0 {
        return Ok(());
    }
    let limit = plinth_runtime::budget::limit_from_env().ok().flatten().unwrap_or(0);
    plinth_runtime::budget::Budget::new(root, limit)
        .give_back(freed, "cache cleanup: unreferenced store blobs and unfinished derived folders")
        .map(|_| ())
        .map_err(|e| super::errors::from_runtime(&plinth_runtime::Error::Budget(e)).plain())
}

pub fn clean_blocking(root: &Path) -> Result<Value, String> {
    let lib = Library::open(root).map_err(|e| super::errors::from_runtime(&e).plain())?;
    let _lock = lib.lock_store();
    let mut cas = lib.open_cas().map_err(|e| super::errors::from_runtime(&e).plain())?;
    let preview = cas.gc(false).map_err(|e| super::errors::err(Code::CacheScanFailed, &[("detail", json!(e.to_string()))]))?;
    let blob_reclaim: u64 = preview.items.iter().map(|i| reclaimable(&i.path)).sum();
    let rep = cas.gc(true).map_err(|e| super::errors::err(Code::CacheCleanFailed, &[("detail", json!(e.to_string()))]))?;
    let (mut der_removed, mut der_reclaim, mut failed) = (0usize, 0u64, vec![]);
    for (p, _) in stale_derived(root) {
        let r = reclaimable(&p);
        match std::fs::remove_dir_all(&p) {
            Ok(()) => {
                der_removed += 1;
                der_reclaim += r;
            }
            Err(e) => failed.push(format!("{}: {e}", p.display())),
        }
    }
    // The bytes that left the disk come out of the library's disk budget, so a cleanup gives the room back.
    let freed = blob_reclaim + der_reclaim;
    give_back(root, freed)?;
    Ok(json!({ "blobs_removed": rep.items.len(), "blob_reclaim_bytes": blob_reclaim, "derived_removed": der_removed, "derived_reclaim_bytes": der_reclaim, "freed_bytes": freed, "budget_given_back_bytes": freed, "failed": failed, "deleted": rep.deleted }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_derived_finds_partial_and_unstamped_but_not_stamped() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("derived").join("strata");
        std::fs::create_dir_all(d.join("gguf-aaaa")).unwrap();
        std::fs::write(d.join("gguf-aaaa").join("build_stamp.json"), "{}").unwrap();
        std::fs::create_dir_all(d.join("gguf-bbbb.partial")).unwrap();
        std::fs::write(d.join("gguf-bbbb.partial").join("x.bin"), vec![0u8; 100]).unwrap();
        std::fs::create_dir_all(d.join("gguf-cccc")).unwrap();
        let mut got: Vec<_> = stale_derived(t.path()).into_iter().map(|(p, w)| (p.file_name().unwrap().to_string_lossy().to_string(), w)).collect();
        got.sort();
        assert_eq!(got, vec![("gguf-bbbb.partial".to_string(), "partial"), ("gguf-cccc".to_string(), "no_stamp")]);
    }

    /// Rows 46 and 47: a cleanup through the app gives the deleted bytes back, so the next conversion is not refused for room
    /// the disk has again.
    #[test]
    fn a_cleanup_gives_its_bytes_back_to_the_librarys_disk_budget() {
        let t = tempfile::tempdir().unwrap();
        let b = plinth_runtime::budget::Budget::new(t.path(), 1000);
        b.begin("an earlier conversion", 700).unwrap().wrote(700).unwrap();
        give_back(t.path(), 400).unwrap();
        assert_eq!(plinth_runtime::budget::Budget::new(t.path(), 1000).used().unwrap(), 300);
        give_back(t.path(), 0).unwrap();
        assert_eq!(plinth_runtime::budget::Budget::new(t.path(), 1000).used().unwrap(), 300, "nothing deleted, nothing given back");
        // a library with no ledger is not given one by a cleanup
        let empty = tempfile::tempdir().unwrap();
        give_back(empty.path(), 100).unwrap();
        assert!(!empty.path().join(plinth_runtime::budget::FILE_NAME).exists());
    }

    #[test]
    fn shared_files_give_nothing_back() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a.bin");
        std::fs::write(&a, vec![1u8; 1000]).unwrap();
        assert_eq!(reclaimable(&a), 1000);
        std::fs::hard_link(&a, t.path().join("b.bin")).unwrap();
        assert_eq!(reclaimable(&a), 0);
    }
}
