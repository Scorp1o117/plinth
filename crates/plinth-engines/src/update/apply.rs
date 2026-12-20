//! The update itself (llama.cpp) and rollback.
//!
//! Order of an update: look up the release, refuse if the build is running, download into the
//! library's `downloads` folder (SHA-256 checked by the downloader and again here), unpack into
//! `<build>.installing` beside the old build, run the start-up test from there, then write
//! `engine.json`, rename the folder to its final name and write `active.json`. The old build is
//! never touched and `active.json` changes last, so a failure at any step leaves it active.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use super::*;
use crate::active;
use crate::adapter::{Progress, ProgressEvent};
use crate::download::{sha256_file, DownloadRequest};
use crate::error::IoContext;
use crate::llama_cpp::builds::{self, Provenance, ProvenanceAsset};
use crate::update::apply_pin;

/// True when `exe` is held open by a running process (Windows refuses a write open of a running
/// program). Works across processes, so a `plinth run` in another console is seen too.
pub fn exe_in_use(exe: &Path) -> bool {
    match std::fs::OpenOptions::new().write(true).open(exe) {
        Ok(_) => false,
        Err(e) => matches!(e.raw_os_error(), Some(32) | Some(33)),
    }
}

fn running_error(b: &InstalledBuild) -> Error {
    Error::AlreadyRunning {
        id: format!("llama.cpp {}", b.build.version),
    }
}

fn step(sink: &dyn Progress, stage: &str, message: impl Into<String>) {
    sink.event(ProgressEvent { task: format!("update: {stage}"), done_bytes: 0, total_bytes: None, message: Some(message.into()) });
}

fn gb(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.1} GB", n as f64 / 1e9)
    } else {
        format!("{:.1} MB", n as f64 / 1e6)
    }
}

pub(super) struct Fail {
    step: &'static str,
    message: String,
    /// The same failure as a message code with parameters, for the UI.
    pub(super) coded: Coded,
    smoke: Option<SmokeReport>,
}

impl Fail {
    fn new(step: &'static str, coded: Coded, message: impl Into<String>) -> Self {
        Self { step, message: message.into(), coded, smoke: None }
    }

    /// The disk budget refused the step.
    fn budget(step: &'static str, e: &plinth_runtime::budget::BudgetError) -> Self {
        Self::new(step, e.coded(), e.to_string())
    }
}

impl Updater {
    /// Updates llama.cpp. `Err` is for a request that cannot start (nothing installed, the build is
    /// running, the download is over the limit, cancelled). Everything that goes wrong after the
    /// download begins comes back as `Ok(report)` with `outcome == Failed` and the old build active.
    pub fn update(&self, engine: EngineId, opts: &UpdateOptions, sink: &dyn Progress) -> Result<UpdateReport> {
        if opts.force_refresh { self.clear_check_cache(); }
        if engine != EngineId::LlamaCpp {
            return self.update_other(engine, opts, sink);
        }
        let t0 = Instant::now();
        let installed = builds::installed(&self.lib);
        let current = installed.first().cloned().ok_or(Error::NoBuild { engine: "llama.cpp".into() })?;
        let backend = opts.backend.unwrap_or(current.build.backend);
        let from = current.build.version.clone();

        step(sink, "lookup", "asking GitHub for the release");
        let target = match self.resolve_llama(opts.to.as_deref(), backend, opts.force_refresh) {
            Ok(t) => t,
            Err(e) => {
                return Ok(self.failed(&current, None, Fail::new("lookup", Coded::new(Code::UpdateLookupFailed).with("detail", plain_error(&e)), format!("Could not find the new build: {}", plain_error(&e))), t0, None));
            }
        };
        let to_ref = BuildRef { engine, version: target.build_tag.clone(), backend };
        let dest = self.lib.build_dir(engine, &to_ref.dir_name());
        let same_as_active = current.build.version == target.build_tag && current.build.backend == backend;
        // The check offers an update only when the newest build is *known* to be newer (`check_llama`: `== Some(Greater)`),
        // and the update has to decide the same way. Without an explicit --to, a build that is already newer than the
        // latest stable one is left alone ...
        let order = issues::compare_versions(&target.build_tag, &from);
        let not_newer = opts.to.is_none() && order.is_some_and(|o| o != Ordering::Greater);
        // ... and a version Plinth cannot compare at all (the `unknown` of a build whose banner it cannot read, a version
        // of another kind) is neither an update nor a downgrade: nothing is downloaded, nothing is switched, and the
        // build stays exactly as it is. `--to` still installs the build the person named, and importing a build or
        // switching to one found on this PC never goes through here.
        if opts.to.is_none() && !same_as_active && order.is_none() {
            return Ok(self.stopped(
                UpdateOutcome::Failed,
                &current,
                Some(&target),
                Fail::new(
                    "lookup",
                    Coded::new(Code::UpdateVersionUncomparable).with("engine", "llama.cpp").with("from", from.clone()).with("build", target.build_tag.clone()),
                    format!(
                        "llama.cpp {from} cannot be compared with the newest build {}, so Plinth neither updated nor went back: nothing was downloaded and no build was switched. Name the build you want with --to, or import it from a local folder.",
                        target.build_tag
                    ),
                ),
                t0,
                None,
            ));
        }
        if same_as_active || not_newer {
            return Ok(UpdateReport {
                engine,
                outcome: UpdateOutcome::AlreadyLatest,
                from: Some(from.clone()),
                to: Some(target.build_tag.clone()),
                backend: Some(backend),
                active_version: Some(from.clone()),
                previous_build: active::read(&self.lib, engine).and_then(|p| p.previous),
                message: if same_as_active { format!("llama.cpp {from} is already the newest build ({}).", target.release_tag) } else { format!("llama.cpp {from} is newer than the latest release ({}, build {}), so nothing was changed.", target.release_tag, target.build_tag) },
                result: if same_as_active {
                    Coded::new(Code::UpdateAlreadyLatest).with("engine", "llama.cpp").with("from", from.clone()).with("tag", target.release_tag.clone())
                } else {
                    Coded::new(Code::UpdateNewerThanRelease).with("engine", "llama.cpp").with("from", from.clone()).with("tag", target.release_tag.clone()).with("build", target.build_tag.clone())
                },
                failed_step: None,
                smoke: None,
                downloaded_bytes: 0,
                metadata_via: Some(target.metadata_via.clone()),
                checksum_trust: None,
                pruned: vec![],
                reclaimed_bytes: 0,
                derived: None,
                log_dir: None,
                elapsed_ms: t0.elapsed().as_millis() as u64,
            });
        }

        // The running build is checked before anything is downloaded.
        if opts.engine_running || (!opts.allow_running_exe && exe_in_use(&current.server_exe)) {
            return Err(running_error(&current));
        }
        let total = target.download_bytes();
        if total > opts.max_download_bytes {
            return Err(Error::Unsupported(format!(
                "This update is a {} download, above the {} limit, so Plinth did not start it.",
                gb(total),
                gb(opts.max_download_bytes)
            )));
        }
        // Where the checksums come from: Plinth's own pins, then github.com's API itself. A mirror
        // delivers bytes only. A build that is already in the library needs no download, but it is reused only
        // when its install record says it came from such a checksum and its files still match (`run_update`).
        let mut target = target;
        if builds::installed_from(&dest).is_none() {
            step(sink, "verify", "getting the checksums from GitHub itself");
            if let Err(fail) = self.establish_trust(&mut target) {
                return Ok(self.failed(&current, Some(&target), fail, t0, None));
            }
        }
        let log_dir = self.lib.root().join("updates").join(format!("{}-llama_cpp-{}", crate::library::utc_compact(SystemTime::now()), target.build_tag));
        std::fs::create_dir_all(&log_dir).at(&log_dir)?;
        let result = self.run_update(&current, &target, &to_ref, &dest, opts, sink, &log_dir);
        let report = match result {
            Ok(mut rep) => {
                rep.elapsed_ms = t0.elapsed().as_millis() as u64;
                rep.log_dir = Some(log_dir.clone());
                rep
            }
            Err(UpdateError::Cancelled) => {
                let _ = std::fs::remove_dir_all(dest.with_extension("installing"));
                return Err(Error::Cancelled);
            }
            Err(UpdateError::Fail(f)) => {
                let _ = std::fs::remove_dir_all(dest.with_extension("installing"));
                self.failed(&current, Some(&target), f, t0, Some(log_dir.clone()))
            }
        };
        let _ = std::fs::write(log_dir.join("report.json"), serde_json::to_vec_pretty(&report).unwrap_or_default());
        Ok(report)
    }

    fn failed(&self, current: &InstalledBuild, target: Option<&LlamaTarget>, f: Fail, t0: Instant, log_dir: Option<PathBuf>) -> UpdateReport {
        self.stopped(UpdateOutcome::Failed, current, target, f, t0, log_dir)
    }

    /// The update did not happen (`Failed`); the old build stays active.
    fn stopped(&self, outcome: UpdateOutcome, current: &InstalledBuild, target: Option<&LlamaTarget>, f: Fail, t0: Instant, log_dir: Option<PathBuf>) -> UpdateReport {
        let old = current.build.version.clone();
        UpdateReport {
            engine: EngineId::LlamaCpp,
            outcome,
            from: Some(old.clone()),
            to: target.map(|t| t.build_tag.clone()),
            backend: Some(current.build.backend),
            active_version: Some(old.clone()),
            previous_build: active::read(&self.lib, EngineId::LlamaCpp).and_then(|p| p.previous),
            message: format!("{} Your current llama.cpp {old} is still active and unchanged.", f.message),
            result: f.coded,
            failed_step: Some(f.step.into()),
            smoke: f.smoke,
            downloaded_bytes: 0,
            metadata_via: target.map(|t| t.metadata_via.clone()),
            checksum_trust: target.map(|t| t.checksum_trust()),
            pruned: vec![],
            reclaimed_bytes: 0,
            derived: None,
            log_dir,
            elapsed_ms: t0.elapsed().as_millis() as u64,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_update(
        &self,
        current: &InstalledBuild,
        target: &LlamaTarget,
        to_ref: &BuildRef,
        dest: &Path,
        opts: &UpdateOptions,
        sink: &dyn Progress,
        log_dir: &Path,
    ) -> std::result::Result<UpdateReport, UpdateError> {
        let engine = EngineId::LlamaCpp;
        let cancelled = || sink.cancelled();
        let from = current.build.version.clone();
        let old_dir = active::dir_name(current);
        let mut downloaded = 0u64;
        let staging = dest.with_extension("installing");

        // Already in the library: only a build this updater installed from a trusted checksum, and whose files are
        // still the ones it recorded, is reused. Anything else in that folder (a manual import, a record that
        // says a mirror vouched for it, changed or extra files) is refused; the folder is left alone.
        let existing = builds::installed_from(dest);
        if existing.is_some() {
            step(sink, "verify", format!("checking the install record and files of {}", to_ref.dir_name()));
            if let Err(why) = builds::check_reusable(dest, target.release_tag.as_str(), &target.assets.iter().map(|a| (a.name.clone(), a.size, a.sha256.clone().filter(|_| a.trust.is_trusted()))).collect::<Vec<_>>()) {
                return Err(Fail::new(
                    "verify",
                    Coded::new(Code::UpdateSwitchFailed).with("detail", why.clone()),
                    format!("{} is already in the library, but Plinth will not switch to it: {why} Remove that folder, or import the build you want with `plinth engine import`.", to_ref.dir_name()),
                )
                .into());
            }
        }
        let build = if let Some(b) = existing.clone() {
            step(sink, "switch", format!("{} is already in the library", to_ref.dir_name()));
            b
        } else {
            // space: the zips plus their unpacked size (about the same again) and a margin
            let total = target.download_bytes();
            std::fs::create_dir_all(self.lib.root()).map_err(|e| Fail::new("download", Coded::new(Code::UpdateLibraryUnusable).with("detail", e.to_string()), format!("The library folder cannot be used: {e}.")))?;
            let free = fs4::available_space(self.lib.root()).unwrap_or(u64::MAX);
            let need = total.saturating_mul(2) + (200 << 20);
            if free < need {
                return Err(Fail::new(
                    "download",
                    Coded::new(Code::UpdateNoSpace).with("needed", need).with("free", free),
                    format!("There is not enough free disk space for the update: {} needed, {} free on the library drive.", gb(need), gb(free)),
                )
                .into());
            }
            // The disk budget (PLINTH_MAX_NEW_BYTES), when set, is asked before anything is fetched.
            let budget = self.budget().map_err(|e| Fail::new("download", e.coded(), e.to_string()))?;
            if let Some(b) = &budget {
                if let Err(e) = b.check(&format!("update llama.cpp to {}", target.build_tag), total.saturating_mul(3)) {
                    return Err(Fail::budget("download", &e).into());
                }
            }
            if staging.exists() {
                std::fs::remove_dir_all(&staging).map_err(|e| Fail::new("unpack", Coded::new(Code::UpdateCleanupFailed).with("detail", e.to_string()), format!("An unfinished earlier update could not be cleaned up: {e}.")))?;
            }
            std::fs::create_dir_all(&staging).map_err(|e| Fail::new("unpack", Coded::new(Code::UpdateStagingFailed).path("path", &staging).with("detail", e.to_string()), format!("Could not create {}: {e}.", staging.display())))?;
            for a in &target.assets {
                if cancelled() {
                    return Err(UpdateError::Cancelled);
                }
                let zip_path = self.lib.downloads_dir().join(&a.name);
                let sha = a.sha256.clone().unwrap_or_default();
                step(sink, "download", format!("{} ({})", a.name, gb(a.size)));
                match self.dl.download(
                    &DownloadRequest { urls: self.gh.download_urls(&a.url), dest: zip_path.clone(), expected_sha256: sha.clone(), expected_size: a.size },
                    sink,
                ) {
                    Ok(()) => {}
                    Err(Error::Cancelled) => return Err(UpdateError::Cancelled),
                    Err(Error::HashMismatch { .. }) => {
                        let _ = std::fs::remove_file(&zip_path);
                        return Err(Fail::new(
                            "download",
                            Coded::new(Code::UpdateDownloadDamaged).with("name", a.name.clone()),
                            format!("The downloaded file {} did not match GitHub's checksum (it was damaged or changed on the way), so it was thrown away.", a.name),
                        )
                        .into());
                    }
                    Err(e) => {
                        return Err(Fail::new("download", Coded::new(Code::UpdateDownloadFailed).with("name", a.name.clone()).with("detail", plain_error(&e)), format!("Downloading {} failed: {}", a.name, plain_error(&e))).into())
                    }
                }
                // The file is checked again here, whatever the downloader did.
                step(sink, "verify", format!("checking {}", a.name));
                let size = std::fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0);
                let actual = sha256_file(&zip_path).unwrap_or_default();
                if size != a.size || actual != sha {
                    let _ = std::fs::remove_file(&zip_path);
                    return Err(Fail::new(
                        "verify",
                        Coded::new(Code::UpdateVerifyFailed).with("name", a.name.clone()),
                        format!("The downloaded file {} failed the check against GitHub's size and checksum, so it was thrown away.", a.name),
                    )
                    .into());
                }
                downloaded += size;
                step(sink, "unpack", a.name.clone());
                if let Err(e) = builds::unpack_asset(&zip_path, &staging, budget.as_ref(), sink) {
                    let _ = std::fs::remove_file(&zip_path);
                    return Err(Fail::new("unpack", Coded::new(Code::UpdateUnpackFailed).with("name", a.name.clone()).with("detail", e.to_string()), format!("The file {} could not be unpacked: {e}.", a.name)).into());
                }
            }
            let exe_name = builds::server_exe_name();
            if !staging.join(&exe_name).is_file() {
                return Err(Fail::new("unpack", Coded::new(Code::UpdateNoServer).with("file", exe_name.as_str()), format!("The download does not contain {exe_name}.")).into());
            }
            crate::platform::make_executable(&staging.join(&exe_name));
            InstalledBuild {
                build: to_ref.clone(),
                root: staging.clone(),
                bin_dir: staging.clone(),
                server_exe: staging.join(&exe_name),
                mode: InstallMode::Downloaded,
                commit: None,
                components: Default::default(),
            }
        };

        if cancelled() {
            return Err(UpdateError::Cancelled);
        }
        // What the new build can do, recorded beside the start-up test, before the switch (a failure here never fails the update).
        let _ = crate::caps::record_build(&self.lib, &build);
        // Start-up test, from the new folder.
        let model = opts
            .smoke_model
            .clone()
            .or_else(|| smoke::find_tiny_model(&self.lib, 1_500_000_000));
        step(
            sink,
            "smoke_test",
            match &model {
                Some(m) => format!("starting the new build with {}", m.file_name().unwrap_or_default().to_string_lossy()),
                None => "no small model in the library: checking the version and that the server starts".into(),
            },
        );
        let smoke_report = smoke::run(&smoke::SmokeOptions {
            exe: &build.server_exe,
            expect_version: Some(&target.build_tag),
            backend: to_ref.backend,
            model: model.as_deref(),
            log_dir: &log_dir.join("smoke"),
            ready_timeout: opts.smoke_timeout,
            on_step: None,
        });
        if !smoke_report.passed {
            let why = smoke_report.failure.clone().unwrap_or_else(|| "it did not pass".into());
            let coded = Coded::new(Code::UpdateSmokeFailed).with("build", target.build_tag.clone()).with("detail", why.clone());
            return Err(Fail { step: "smoke_test", message: format!("The new build {} did not pass the start-up test. {why}", target.build_tag), coded, smoke: Some(smoke_report) }.into());
        }

        // Switch.
        step(sink, "switch", format!("making {} the active build", to_ref.dir_name()));
        let installed_build = if existing.is_some() {
            build
        } else {
            let commit = builds::read_version(&build.server_exe).and_then(|(_, c)| c);
            builds::finalize_download(
                &staging,
                dest,
                to_ref,
                commit,
                Provenance {
                    release: target.release_tag.clone(),
                    assets: target
                        .assets
                        .iter()
                        .map(|a| ProvenanceAsset { name: a.name.clone(), size: a.size, sha256: a.sha256.clone().unwrap_or_default(), trust: Some(a.trust) })
                        .collect(),
                    metadata_via: target.metadata_via.clone(),
                    files: Vec::new(), // filled in from the unpacked folder by finalize_download
                },
            )
            .map_err(|e| Fail::new("switch", Coded::new(Code::UpdateSwitchFailed).with("detail", e.to_string()), format!("The new build could not be put in place: {e}.")))?
        };
        let new_dir = active::dir_name(&installed_build);
        let note = format!("update {from} -> {}", target.build_tag);
        active::write(&self.lib, EngineId::LlamaCpp, &new_dir, Some(&old_dir), &note)
            .map_err(|e| Fail::new("switch", Coded::new(Code::UpdateSwitchFailed).with("detail", e.to_string()), format!("The active build could not be changed: {e}.")))?;
        // The archives have done their job.
        for a in &target.assets {
            let _ = std::fs::remove_file(self.lib.downloads_dir().join(&a.name));
        }
        // Older builds go only after the new one passed its test and became active.
        let (pruned, reclaimed, prune_note) = if opts.prune_old {
            match self.prune_old_builds(engine) {
                Ok(p) => {
                    let note = if p.removed.is_empty() { String::new() } else { format!(" Removed {} older build{} and freed {}.", p.removed.len(), if p.removed.len() == 1 { "" } else { "s" }, gb(p.reclaimed_bytes)) };
                    (p.removed, p.reclaimed_bytes, note)
                }
                Err(_) => (vec![], 0, String::new()),
            }
        } else {
            (vec![], 0, String::new())
        };
        let removed_n = pruned.len();
        let result = if existing.is_some() {
            Coded::new(Code::UpdateSwitched).with("engine", "llama.cpp").with("to", target.build_tag.clone()).with("from", from.clone()).with("removed", removed_n).with("reclaimed", reclaimed)
        } else {
            Coded::new(Code::UpdateUpdated)
                .with("engine", "llama.cpp")
                .with("from", from.clone())
                .with("to", target.build_tag.clone())
                .with("with_model", smoke_report.kind == SmokeKind::Model)
                .with("removed", removed_n)
                .with("reclaimed", reclaimed)
                .with("unverified", false)
        };
        let (outcome, message) = if existing.is_some() {
            (UpdateOutcome::SwitchedToExisting, format!("llama.cpp {} was already in the library; it passed the start-up test and is now active. {from} is kept.{prune_note}", target.build_tag))
        } else {
            (
                UpdateOutcome::Updated,
                format!(
                    "llama.cpp is now {} (was {from}). It passed the start-up test{}. {from} is kept; `rollback` switches back.{prune_note}",
                    target.build_tag,
                    if smoke_report.kind == SmokeKind::Model { " with a small model" } else { " (version and server start; no small model was available)" }
                ),
            )
        };
        Ok(UpdateReport {
            engine,
            outcome,
            from: Some(from),
            to: Some(target.build_tag.clone()),
            backend: Some(to_ref.backend),
            active_version: Some(target.build_tag.clone()),
            previous_build: Some(old_dir),
            message,
            result,
            failed_step: None,
            smoke: Some(smoke_report),
            downloaded_bytes: downloaded,
            metadata_via: Some(target.metadata_via.clone()),
            checksum_trust: if existing.is_some() { None } else { Some(target.checksum_trust()) },
            pruned,
            reclaimed_bytes: reclaimed,
            derived: None,
            log_dir: None,
            elapsed_ms: 0,
        })
    }

    /// Settles where the checksum of every file comes from, strongest first (see [`super::trust`]):
    ///
    /// 1. Plinth's own pin (already on the file when the catalog knows it);
    /// 2. the signed engine list ([`crate::engine_manifest`]), fetched through the mirrors — the source that works on a
    ///    network where `api.github.com` does not answer;
    /// 3. `api.github.com` itself, asked directly with the user's token when there is one — kept as an additional
    ///    source, not the only one.
    ///
    /// A mirror's word alone never installs anything: a mirror that serves a forged build can serve a matching
    /// checksum with it. Mirrors deliver bytes only.
    ///
    /// `Ok`: every file has a checksum from a pin, the signed list or `api.github.com`. `Err`: nothing may be
    /// downloaded — a conflict, no source that could vouch, or a signature that did not verify (which ends the walk:
    /// no other source is asked after it). The message names every source that was asked and what it said.
    pub(super) fn establish_trust(&self, target: &mut LlamaTarget) -> std::result::Result<(), Fail> {
        let failed = |step: &'static str, coded: Coded, msg: String| Fail::new(step, coded, msg);
        if let Some(c) = target.assets.iter().find_map(|a| a.conflict.clone()) {
            return Err(failed("verify", Coded::new(Code::UpdateChecksumConflict).with("detail", c.clone()), format!("{c} Nothing was downloaded.")));
        }
        let mut notes: Vec<String> = Vec::new();

        // 2. the signed engine list
        if target.assets.iter().any(|a| !a.trust.is_trusted()) {
            let signed = self.signed_manifest();
            if signed.stops_the_walk() {
                let why = signed.summary();
                return Err(failed("verify", Coded::new(Code::UpdateManifestRejected).with("detail", why.clone()), format!("{why} Plinth did not ask any other source, and nothing was downloaded.")));
            }
            match &signed.doc {
                Some(doc) => match super::trust::apply_to_assets(&mut target.assets, EngineId::LlamaCpp, doc) {
                    Ok(0) => notes.push(format!("{} does not list {}", signed.summary(), target.untrusted_names().join(", "))),
                    Ok(_) => notes.push(format!("{} lists {}", signed.summary(), target.assets.iter().filter(|a| a.trust == ChecksumTrust::SignedManifest).map(|a| a.name.as_str()).collect::<Vec<_>>().join(", "))),
                    Err(why) => return Err(failed("verify", Coded::new(Code::UpdateChecksumConflict).with("detail", why.clone()), format!("{why} Nothing was downloaded."))),
                },
                None => notes.push(signed.summary()),
            }
            notes.extend(signed.notes.iter().cloned());
            if let Some(c) = target.assets.iter().find_map(|a| a.conflict.clone()) {
                return Err(failed("verify", Coded::new(Code::UpdateChecksumConflict).with("detail", c.clone()), format!("{c} Nothing was downloaded.")));
            }
        }

        // 3. api.github.com, as an additional source
        if target.assets.iter().any(|a| !a.trust.is_trusted()) {
            let mut answered = false;
            if let Some(path) = target.assets_path.clone() {
                if let Some(body) = self.gh.official_get(&path) {
                    if let Some(rel) = github::parse_release(&body, "release").ok().filter(|r| r.tag_name == target.build_tag) {
                        for a in target.assets.iter_mut().filter(|a| !a.trust.is_trusted()) {
                            let Some(off) = rel.assets.iter().find(|x| x.name == a.name) else { continue };
                            let Some(digest) = off.sha256() else { continue };
                            answered = true;
                            if a.sha256.as_deref().is_some_and(|m| m != digest) || (a.size != 0 && off.size != 0 && a.size != off.size) {
                                return Err(failed(
                                    "verify",
                                    Coded::new(Code::UpdateMirrorMismatch).with("name", a.name.clone()),
                                    format!(
                                        "The mirror gave a different checksum or size for {} than github.com does, so nothing was downloaded. The mirror may be damaged or tampered with.",
                                        a.name
                                    ),
                                ));
                            }
                            a.sha256 = Some(digest);
                            if off.size != 0 {
                                a.size = off.size;
                            }
                            a.trust = ChecksumTrust::GithubOfficial;
                            apply_pin(a);
                            if let Some(c) = &a.conflict {
                                return Err(failed("verify", Coded::new(Code::UpdateChecksumConflict).with("detail", c.clone()), format!("{c} Nothing was downloaded.")));
                            }
                        }
                    }
                }
            }
            notes.push(if answered {
                "api.github.com answered, but not for these files".into()
            } else if self.gh.has_token() {
                "api.github.com did not answer, even with your token".to_string()
            } else {
                "api.github.com did not answer (it limits requests without a token; setting GITHUB_TOKEN to your own GitHub token raises the limit)".to_string()
            });
        }

        let loose = target.untrusted_names();
        if loose.is_empty() {
            return Ok(());
        }
        // Every source that was asked names itself here, so "can't verify" is never the whole answer.
        let sources = notes.join("; ");
        Err(failed(
            "verify",
            Coded::new(Code::UpdateNoSource).with("build", target.build_tag.clone()).with("sources", sources.clone()),
            format!(
                "Plinth could not check the files of build {} ({}), so nothing was downloaded. Sources asked: {sources}.                  A build you downloaded yourself can be installed with `plinth engine import`.",
                target.build_tag,
                loose.join(", ")
            ),
        ))
    }

    /// Switches back to the previous build of llama.cpp after a short version check.
    pub fn rollback(&self, engine: EngineId, engine_running: bool) -> Result<RollbackReport> {
        if engine != EngineId::LlamaCpp {
            return self.rollback_other(engine, engine_running);
        }
        let list = builds::installed(&self.lib);
        let current = list.first().ok_or(Error::NoBuild { engine: "llama.cpp".into() })?;
        let ptr = active::read(&self.lib, engine);
        let prev_name = ptr
            .and_then(|p| p.previous)
            .ok_or_else(|| Error::Unsupported("There is no earlier llama.cpp build to go back to: it has not been updated by Plinth.".into()))?;
        let prev = list
            .iter()
            .find(|b| active::dir_name(b) == prev_name)
            .ok_or_else(|| Error::Unsupported(format!("The earlier build {prev_name} is no longer in the library, so there is nothing to go back to.")))?;
        if engine_running || exe_in_use(&current.server_exe) {
            return Err(running_error(current));
        }
        if builds::read_version(&prev.server_exe).is_none() {
            return Err(Error::Unsupported(format!(
                "The earlier build {} does not start any more (its files may have been removed or blocked), so Plinth stayed on {}.",
                prev.build.version, current.build.version
            )));
        }
        let cur_dir = active::dir_name(current);
        // The target owns its own capabilities. Revalidate its executable and control
        // identity after the startup test, including a rollback to a legacy build.
        let _ = crate::caps::record_build(&self.lib, prev);
        let note = format!("rollback {} -> {}", current.build.version, prev.build.version);
        active::write(&self.lib, engine, &prev_name, Some(&cur_dir), &note)?;
        Ok(RollbackReport {
            engine,
            from: current.build.version.clone(),
            to: prev.build.version.clone(),
            message: format!("llama.cpp is back on {} (was {}). {} is kept; run rollback again to return to it.", prev.build.version, current.build.version, current.build.version),
            result: Coded::new(Code::RollbackDone).with("to", prev.build.version.clone()).with("from", current.build.version.clone()),
        })
    }
}

enum UpdateError {
    Fail(Fail),
    Cancelled,
}

impl From<Fail> for UpdateError {
    fn from(f: Fail) -> Self {
        UpdateError::Fail(f)
    }
}
