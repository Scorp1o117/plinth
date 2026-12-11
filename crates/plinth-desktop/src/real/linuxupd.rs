//! Linux package updates (0.1.7): the AppImage replaces itself, the `.deb` is only downloaded.
//!
//! The manifest, the version gate, the sha256/size check and the one write (the AppImage rename) live in
//! `plinth_core::appupdate`, where they are unit-tested without a webview; this module is the part that talks to the
//! release server, the disk and the window:
//!
//! * **AppImage** (`APPDIR`/`APPIMAGE` set): the new file is downloaded beside the running one, checked against the
//!   sha256 and the size in `latest.json`, made executable and renamed over the running file, which is kept as
//!   `<name>.old` until the next successful start. No root: the file belongs to the person who runs it. A refused or
//!   partial download leaves the running file untouched, and the page says so.
//! * **deb** (`/usr/bin/plinth-desktop`): a root-owned file is never replaced. The `.deb` is downloaded into the
//!   person's downloads folder, checked the same way, and the page shows `sudo apt install ./Plinth_<ver>_amd64.deb`
//!   next to an "open the folder" button. The app never runs `sudo` or `pkexec`.
//!
//! Both packages are unsigned. The integrity check is the sha256 and size that the *signed* `latest.json` carries. The
//! manifest is fetched from the ordered sources and its detached signature is verified before a URL or a digest is used
//! (`updchannel`), so the package may come from a configured mirror in the explicit `<base>/<official url>` shape while a
//! mirror still cannot change the bytes: it cannot change the signed manifest, and it cannot match its sha256. A
//! download over plain http, or from a host that is neither this repository's release asset nor a configured mirror, is
//! refused before a byte is written.

use super::{
    errors::coded_string,
    state::{now_ms, App},
};
use futures_util::StreamExt;
use plinth_core::appupdate::{self as core, PackageKind, Plan, Refuse};
use plinth_core::msg::Code;
use serde_json::{json, Value};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager};

/// The last state the page was told, the same way `updater` keeps its own.
static STATE: Mutex<Option<Value>> = Mutex::new(None);
/// What the last check offered, so a download does not have to ask the server again.
static OFFER: Mutex<Option<Offer>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);

#[derive(Clone)]
struct Offer {
    plan: Plan,
    notes: String,
}

/// Which package this copy runs from, decided from the environment and the executable.
pub fn kind() -> PackageKind {
    let exe = std::env::current_exe().ok();
    PackageKind::detect(
        std::env::var_os("APPDIR").as_deref(),
        std::env::var_os("APPIMAGE").as_deref(),
        exe.as_deref(),
    )
}

/// A Linux install this flow is responsible for (an AppImage or a dpkg install), not a dev build.
pub fn managed() -> bool {
    kind() != PackageKind::Unmanaged
}

/// The AppImage file the person started, from its own runtime variable.
fn appimage_path() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_absolute())
}

/// Where a downloaded `.deb` goes: the person's downloads folder, else `<data dir>/updates`.
fn download_folder(h: &AppHandle) -> PathBuf {
    h.path()
        .download_dir()
        .ok()
        .or_else(|| h.path().home_dir().ok().map(|d| d.join("Downloads")))
        .unwrap_or_else(|| super::settings::data_dir().join("updates"))
}

fn release_repo() -> Option<String> {
    crate::release::repo().map(str::to_string)
}

fn set_state(h: &AppHandle, v: Value) {
    *STATE.lock().unwrap() = Some(v.clone());
    let _ = h.emit("linux_update://state", v);
}

fn state_now() -> Value {
    STATE.lock().unwrap().clone().unwrap_or_else(|| json!({ "state": "idle" }))
}

/// What the page draws: the package, the running version, the last state and the addresses the flow uses.
pub fn status(app: &App, h: &AppHandle) -> Value {
    let kind = kind();
    let mut s = state_now();
    s["kind"] = json!(kind.code());
    s["current"] = json!(h.package_info().version.to_string());
    s["mode"] = json!(super::updater::mode(app));
    // `endpoint` is the name the shared address field of the card reads (js/updatesrc.js); it is the same manifest.
    s["manifest_url"] = json!(super::updater::endpoint(app).unwrap_or_default());
    s["endpoint"] = s["manifest_url"].clone();
    // The honesty line the page shows: the packages are unsigned; the manifest is signed (when this build embeds the key)
    // and the sha256/size come from those signed bytes. `signed` stays the package fact; `manifest_signed` is the channel.
    s["signed"] = json!(false);
    s["manifest_signed"] = json!(super::updchannel::signed_channel());
    s["integrity"] = json!("sha256+manifest-signature");
    s["repo"] = json!(release_repo().unwrap_or_default());
    s["folder"] = json!(download_folder(h).display().to_string());
    s["running_file"] = json!(match kind {
        PackageKind::AppImage => appimage_path().map(|p| p.display().to_string()).unwrap_or_default(),
        PackageKind::Deb => core::DEB_EXE.to_string(),
        PackageKind::Unmanaged => String::new(),
    });
    if s.get("release_url").is_none_or(|v| v.is_null()) {
        if let Some(url) = s.get("version").and_then(Value::as_str).and_then(crate::release::tag_url) {
            s["release_url"] = json!(url);
        }
    }
    s
}

/// An HTTP client for the release server: the settings proxy when one is set, redirects only to https, a timeout.
fn client(app: &App) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        // GitHub serves a release asset through a redirect; the hop must be https too, and a redirect chain ends.
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.url().scheme() == "https" && attempt.previous().len() < 8 {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }));
    match super::errors::parse_proxy(&app.settings().proxy, Code::AppUpdateProxyBad) {
        Ok(Some(p)) => b = b.proxy(reqwest::Proxy::all(p).map_err(|e| e.to_string())?),
        Ok(None) => {}
        Err(e) => return Err(coded_string(&e)),
    }
    b.build().map_err(|e| e.to_string())
}

fn error_state(detail: &str, reason: &str) -> Value {
    json!({ "state": "error", "reason": reason, "detail": detail, "checked_ms": now_ms() })
}

/// Ask the manifest, gate on the running version, and offer the package this copy runs from.
pub async fn check(app: &std::sync::Arc<App>, h: &AppHandle, manual: bool) -> Result<Value, String> {
    let kind = kind();
    if kind == PackageKind::Unmanaged {
        // A dev build or a copy started from a folder: there is no package to replace, and the page says exactly that.
        set_state(h, json!({ "state": "refused", "reason": Refuse::Unmanaged.code(), "checked_ms": now_ms() }));
        return Ok(status(app, h));
    }
    let channel = match super::updchannel::channel(app) {
        Ok(c) => c,
        Err(e) => {
            if e.code == Code::AppUpdateNoSource {
                set_state(h, json!({ "state": "no_source", "checked_ms": now_ms() }));
                return Ok(status(app, h));
            }
            set_state(h, error_state(&coded_string(&e), "endpoint_https"));
            return if manual { Err(coded_string(&e)) } else { Ok(status(app, h)) };
        }
    };
    let Some(repo) = release_repo() else {
        let v = error_state("this build names no repository", "no_repo");
        set_state(h, v);
        return if manual { Err("this build names no repository, so a release asset cannot be checked".into()) } else { Ok(status(app, h)) };
    };
    if BUSY.swap(true, Ordering::SeqCst) {
        return Ok(status(app, h));
    }
    set_state(h, json!({ "state": "checking" }));
    let result = check_inner(app, h, &channel, &repo).await;
    BUSY.store(false, Ordering::SeqCst);
    match result {
        Ok(()) => {
            let st = status(app, h);
            if manual {
                return Ok(st);
            }
            // Auto mode downloads at once, exactly like the Windows flow; the install stays a separate, visible step.
            if st["state"] == "available" {
                if super::updater::mode(app) == "auto" {
                    let _ = download(app, h).await;
                } else {
                    super::notify::send(app, h, "update", "update_available", &[("version", st["version"].clone())]);
                }
            }
            Ok(status(app, h))
        }
        Err(e) => {
            // Name the cause: a bad signature, a stale/replayed manifest and a downgrade are not "the network was down".
            let reason = match e.code {
                Code::AppUpdateSignature | Code::AppUpdateSignatureMissing => "signature",
                Code::AppUpdateStale => "stale",
                Code::AppUpdateDowngrade => "downgrade",
                _ => "unreachable",
            };
            set_state(h, json!({ "state": "error", "reason": reason, "detail": e.to_string(), "checked_ms": now_ms() }));
            app.log(h, "warn", "update", format!("The Linux update check did not succeed: {e}"));
            if manual {
                Err(coded_string(&e))
            } else {
                Ok(status(app, h))
            }
        }
    }
}

async fn check_inner(app: &std::sync::Arc<App>, h: &AppHandle, channel: &super::updchannel::Channel, repo: &str) -> Result<(), plinth_core::msg::Coded> {
    let verified = super::updchannel::fetch(app, h, channel).await?;
    let manifest = verified.manifest().clone();
    let package_base = verified.package_base.clone();
    let current = h.package_info().version.to_string();
    // The plan applies the mirror base to the signed package URL and keeps the signed sha256/size.
    let plan = plinth_core::appupdate::trust::plan_via(&manifest, kind(), &current, repo, package_base.as_deref());
    super::updchannel::stamp_check(app);
    app.save_ui();
    let release_url = crate::release::tag_url(match &plan {
        Plan::UpToDate { version } => version,
        other => other.entry().map(|e| e.version.as_str()).unwrap_or(&manifest.version),
    });
    let mut base = json!({ "version": manifest.version, "notes": manifest.notes, "checked_ms": now_ms(), "manifest_signed": verified.signed(), "source": verified.source.label });
    if let Some(u) = release_url {
        base["release_url"] = json!(u);
    }
    match &plan {
        Plan::UpToDate { version } => {
            *OFFER.lock().unwrap() = None;
            app.log(h, "info", "update", format!("Already the latest version ({version})"));
            base["state"] = json!("up_to_date");
            set_state(h, base);
        }
        Plan::Refuse(reason) => {
            *OFFER.lock().unwrap() = None;
            app.log(h, "warn", "update", format!("This release cannot update this install: {}", refuse_line(*reason)));
            base["state"] = json!("refused");
            base["reason"] = json!(reason.code());
            set_state(h, base);
        }
        Plan::AppImage { entry, file } | Plan::Deb { entry, file, .. } => {
            app.log(h, "info", "update", format!("Found version {} (current {current}) from {} (manifest signed: {})", entry.version, verified.source.label, verified.signed()));
            *OFFER.lock().unwrap() = Some(Offer { plan: plan.clone(), notes: manifest.notes.clone() });
            base["state"] = json!("available");
            base["version"] = json!(entry.version);
            base["url"] = json!(entry.url);
            base["sha256"] = json!(entry.sha256);
            base["size"] = json!(entry.size);
            base["file"] = json!(file);
            if let Plan::Deb { command, .. } = &plan {
                base["command"] = json!(command);
            }
            set_state(h, base);
        }
    }
    Ok(())
}

fn refuse_line(r: Refuse) -> &'static str {
    match r {
        Refuse::NoEntry => "the manifest names no package of this kind",
        Refuse::BadVersion => "a version in the manifest cannot be compared",
        Refuse::NotHttps => "the package address is not https",
        Refuse::NotReleaseHost => "the package address is not a release asset of this repository",
        Refuse::BadFileName => "the package file name is not a plain .AppImage or .deb name",
        Refuse::Unmanaged => "this copy is neither an AppImage nor a dpkg install",
    }
}

/// Download what the last check offered, verify it, and then either replace the AppImage or leave the `.deb` for the
/// person. Nothing is replaced when the check fails: the state says which check failed, and the old install stays.
pub async fn download(app: &std::sync::Arc<App>, h: &AppHandle) -> Result<Value, String> {
    let Some(offer) = OFFER.lock().unwrap().clone() else {
        return Err("there is no newer package to download; check for updates first".into());
    };
    if BUSY.swap(true, Ordering::SeqCst) {
        return Ok(status(app, h));
    }
    let result = download_inner(app, h, &offer).await;
    BUSY.store(false, Ordering::SeqCst);
    match result {
        Ok(()) => Ok(status(app, h)),
        Err(e) => {
            set_state(h, error_state(&e, "download_failed"));
            app.log(h, "error", "update", format!("The Linux package was not installed: {e}"));
            Err(e)
        }
    }
}

/// A download into `staged`, reporting progress, refusing a body that does not have the manifest's length.
async fn fetch(app: &App, h: &AppHandle, entry: &core::LinuxEntry, staged: &Path) -> Result<(), String> {
    let c = client(app)?;
    let resp = c.get(&entry.url).send().await.map_err(|e| format!("{}: {e}", entry.url))?;
    if !resp.status().is_success() {
        return Err(format!("{} answered {}", entry.url, resp.status()));
    }
    if let Some(len) = resp.content_length() {
        if len != entry.size {
            return Err(format!("the server sends {len} bytes, the manifest says {}; nothing was replaced", entry.size));
        }
    }
    let mut file = std::fs::File::create(staged).map_err(|e| format!("{}: {e}", staged.display()))?;
    let mut done = 0u64;
    let total = entry.size;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("the download broke after {done} of {total} bytes: {e}"))?;
        file.write_all(&chunk).map_err(|e| format!("{}: {e}", staged.display()))?;
        done += chunk.len() as u64;
        if done > total {
            return Err(format!("the server sends more than the {total} bytes the manifest names"));
        }
        let pct = if total > 0 { done as f64 / total as f64 } else { 0.0 };
        let _ = h.emit("linux_update://progress", json!({ "version": entry.version, "bytes_done": done, "bytes_total": total, "pct": pct }));
    }
    file.sync_all().map_err(|e| e.to_string())?;
    Ok(())
}

async fn download_inner(app: &std::sync::Arc<App>, h: &AppHandle, offer: &Offer) -> Result<(), String> {
    let entry = offer.plan.entry().cloned().ok_or("the offer carries no package")?;
    set_state(h, json!({ "state": "downloading", "version": entry.version, "pct": 0.0, "size": entry.size, "sha256": entry.sha256 }));
    app.log(h, "info", "update", format!("Downloading {} {} bytes from {}", entry.version, entry.size, entry.url));
    match &offer.plan {
        Plan::AppImage { file, .. } => {
            let current = appimage_path().ok_or("this copy has no AppImage file to replace (APPIMAGE is not set)")?;
            let dir = current.parent().map(Path::to_path_buf).ok_or("the AppImage has no folder")?;
            let staged = dir.join(format!(".{file}.new"));
            let _ = std::fs::remove_file(&staged);
            let r = fetch(app, h, &entry, &staged).await.and_then(|()| {
                core::verify_file(&entry, &staged).map_err(|e| format!("the download was refused ({e}); nothing was replaced"))?;
                app.log(h, "info", "update", format!("The sha256 and the size of {} match latest.json", entry.version));
                core::replace_appimage(&current, &staged)
                    .map(|old| {
                        app.log(h, "info", "update", format!("Replaced {}; the previous copy is {} until the next start", current.display(), old.display()));
                    })
                    .map_err(|e| e.to_string())
            });
            if let Err(e) = r {
                let _ = std::fs::remove_file(&staged);
                return Err(e);
            }
            set_state(
                h,
                json!({
                    "state": "ready",
                    "version": entry.version,
                    "current": h.package_info().version.to_string(),
                    "file": file,
                    "path": current.display().to_string(),
                    "old": core::old_path(&current).display().to_string(),
                    "sha256": entry.sha256,
                    "size": entry.size,
                    "notes": offer.notes,
                    "release_url": crate::release::tag_url(&entry.version),
                    "checked_ms": now_ms(),
                }),
            );
            super::notify::send(app, h, "update", "update_downloaded", &[("version", json!(entry.version))]);
            Ok(())
        }
        Plan::Deb { file, command, .. } => {
            let dir = download_folder(h);
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let final_path = dir.join(file);
            let staged = dir.join(format!("{file}.part"));
            let _ = std::fs::remove_file(&staged);
            let r = fetch(app, h, &entry, &staged).await.and_then(|()| {
                core::verify_file(&entry, &staged).map_err(|e| format!("the download was refused ({e}); nothing was saved"))?;
                let _ = std::fs::remove_file(&final_path);
                std::fs::rename(&staged, &final_path).map_err(|e| format!("{}: {e}", final_path.display()))
            });
            if let Err(e) = r {
                let _ = std::fs::remove_file(&staged);
                return Err(e);
            }
            app.log(h, "info", "update", format!("Saved {}; it is installed with `{command}` and nothing runs it for you", final_path.display()));
            set_state(
                h,
                json!({
                    "state": "downloaded",
                    "version": entry.version,
                    "current": h.package_info().version.to_string(),
                    "file": file,
                    "path": final_path.display().to_string(),
                    "folder": dir.display().to_string(),
                    "command": command,
                    "sha256": entry.sha256,
                    "size": entry.size,
                    "notes": offer.notes,
                    "release_url": crate::release::tag_url(&entry.version),
                    "checked_ms": now_ms(),
                }),
            );
            super::notify::send(app, h, "update", "update_downloaded", &[("version", json!(entry.version))]);
            Ok(())
        }
        other => Err(format!("nothing to download for {other:?}")),
    }
}

/// Start the file that replaced this one and leave. Only an AppImage whose replacement went through can do this.
pub fn relaunch(app: &std::sync::Arc<App>, h: &AppHandle) -> Result<(), String> {
    if kind() != PackageKind::AppImage {
        return Err("only an AppImage starts the replaced file again".into());
    }
    let path = appimage_path().ok_or("this copy has no AppImage file to start")?;
    let current = h.package_info().version.to_string();
    let ready = state_now();
    if ready["state"] != json!("ready") {
        return Err("no replacement has been made yet".into());
    }
    if !path.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    app.log(h, "info", "update", format!("Starting {} (this build is {current})", path.display()));
    // The new process waits for this one before it opens the gateway, so the port is free by the time it binds.
    let wait = std::process::id().to_string();
    // The AppImage runtime's own variables describe the mount of the old file; the new one sets them again itself.
    let mut cmd = std::process::Command::new(&path);
    for k in ["APPDIR", "APPIMAGE", "ARGV0", "OWD", "LD_LIBRARY_PATH", "LD_PRELOAD"] {
        cmd.env_remove(k);
    }
    cmd.env(WAIT_ENV, &wait);
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    // Dropping the handle does not wait for the child; it runs on its own, and this process is about to exit.
    cmd.spawn().map_err(|e| format!("{}: {e}", path.display()))?;
    let (st, hh) = (app.clone(), h.clone());
    tauri::async_runtime::spawn(async move {
        super::engine::shutdown(&st, &hh).await;
        hh.exit(0);
    });
    Ok(())
}

/// The variable a restart passes: the pid of the process that started the new one and is about to exit.
pub const WAIT_ENV: &str = "PLINTH_WAIT_PID";

/// The start of a restarted AppImage waits for the process that started it, so the gateway port it used is free before this
/// process binds it. It is bounded: a pid that never disappears (or is reused) costs a few seconds, never a hang.
pub async fn wait_for_previous_process() {
    let Some(pid) = std::env::var(WAIT_ENV).ok().and_then(|s| s.parse::<u32>().ok()) else { return };
    std::env::remove_var(WAIT_ENV);
    for _ in 0..100 {
        if !Path::new(&format!("/proc/{pid}")).exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Show the folder the download went into (the page's "open the downloads folder" action).
pub fn open_folder(h: &AppHandle) -> Result<(), String> {
    let s = state_now();
    let folder = s["folder"].as_str().map(str::to_string).unwrap_or_else(|| download_folder(h).display().to_string());
    let path = match kind() {
        PackageKind::AppImage => appimage_path().map(|p| p.display().to_string()).unwrap_or(folder),
        _ => folder,
    };
    super::feedback::reveal(h, &path)
}

/// At start: the file this process is running replaced the one before it successfully, so the kept `.old` can go.
/// A start that never gets here leaves it, which is the manual fallback.
pub fn finish_start(app: &App, h: &AppHandle) {
    if kind() != PackageKind::AppImage {
        return;
    }
    let Some(current) = appimage_path() else { return };
    if core::finish_start(&current) {
        app.log(h, "info", "update", format!("The previous AppImage {} is no longer needed and was removed", core::old_path(&current).display()));
    }
}
