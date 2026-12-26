//! Desktop launch checks. Trust the gateway that owns the socket and the installed build records.
//! A diagnostic must never bind a port, run an engine, fetch a dependency or change settings.

use super::{
    diag,
    errors::{UiErr, OPEN_SETTINGS},
};
use plinth_core::msg::{Code, Coded};
use plinth_engines::{
    adapter::EngineAdapter, basalt, gateway::Gateway, EngineId, HardwareFacts, HwClass, InstalledBuild, NvidiaGen, SupportLevel,
};
use regex::Regex;
use std::sync::OnceLock;

pub(super) fn gateway_failure(error: &plinth_engines::Error, port: u16) -> Coded {
    let text = error.to_string();
    // bind_checked appends "is another program using this port?" to *every* bind error.
    // Match only the OS evidence, including localized Windows and Linux errors.
    let lower = text.to_ascii_lowercase();
    if lower.contains("(os error 10048)") || lower.contains("(os error 98)") || lower.contains("address already in use") {
        Coded::new(Code::GatewayPortTaken).with("port", port)
    } else {
        Coded::new(Code::GatewayOpenFailed).with("detail", diag::redact(&text))
    }
}

pub(super) fn listener(gateway: &Gateway) -> Result<(), UiErr> {
    // Slot::Failed is handled by ensure_host. A host can also survive a failed rebind.
    if gateway.is_listening() {
        Ok(())
    } else {
        Err(UiErr::new(
            Coded::new(Code::GatewayOpenFailed).with("detail", gateway.addr().to_string()),
            &[OPEN_SETTINGS],
        ))
    }
}

/// A specialist's binary gate is authoritative only for a known target. A missing probe can
/// look like CPU-only hardware, and on a mixed PC the primary card may not be the launch card.
/// Leave those decisions to the actual plan. Model verification and memory are advisory.
pub(super) fn specialist(adapter: &dyn EngineAdapter, facts: &HardwareFacts) -> Result<(), UiErr> {
    if facts.gpus.len() != 1
        || matches!(
            HwClass::of(facts),
            HwClass::Cpu | HwClass::Amd(plinth_engines::AmdFamily::Unknown) | HwClass::Nvidia(NvidiaGen::Unknown | NvidiaGen::Other)
        )
    {
        return Ok(());
    }
    let support = adapter.probe_support(facts);
    if support.level == SupportLevel::Unsupported {
        let msg = Coded::new(Code::QengUnsupported)
            .with("engine", adapter.id().label())
            .with("reason", support.reasons.join(" "));
        return Err(UiErr::of(msg));
    }
    Ok(())
}

/// Advisory only. Windows may resolve a DLL from outside the build. With several eligible builds
/// the selected one depends on the model, so report only names missing from all of them.
pub(super) fn missing_runtime(id: EngineId, builds: &[InstalledBuild]) -> Vec<String> {
    if !cfg!(windows) || id != EngineId::Basalt {
        return vec![];
    }
    let mut sets = builds.iter().map(basalt::missing_cuda_runtime);
    let mut missing = sets.next().unwrap_or_default();
    for other in sets {
        missing.retain(|name| other.contains(name));
    }
    missing
}

/// Clean diagnostic text before logging, notifying, emitting the instance and recording the run.
/// Leave functional fields (e.g. the native pack folder used by Reveal) alone.
pub(super) fn redacted(mut failure: UiErr) -> UiErr {
    static EXTRA: OnceLock<Regex> = OnceLock::new();
    let extra = EXTRA.get_or_init(|| Regex::new(
        r#"(?i)(?:\b(?:authorization|proxy-authorization)\s*:\s*[^\r\n]+|(?:--|\b)(?:[\w-]*token|api[_-]?key|access[_-]?key|password|secret|bearer)(?:\s*[:=]\s*|\s+)(?:"[^"]*"|'[^']*'|\S+)|https?://\S+|/(?:home|Users)/[^/\r\n]+)"#
    ).expect("launch redaction"));
    for key in ["reason", "detail", "engine_error", "run_dir"] {
        if let Some(serde_json::Value::String(text)) = failure.coded.params.get_mut(key) {
            let clean = extra.replace_all(text, "<redacted>");
            *text = diag::redact(&clean).chars().take(1024).collect();
        }
    }
    failure
}

#[cfg(test)]
mod tests {
    use super::*;
    use plinth_engines::{gateway::GatewayConfig, Backend, BuildRef, Error, InstallMode};

    #[tokio::test]
    async fn our_listener_is_ready_a_second_bind_is_busy_and_closed_is_distinct() {
        let gateway = Gateway::start(GatewayConfig {
            listen: ([127, 0, 0, 1], 0).into(),
            ..Default::default()
        })
        .await
        .unwrap();
        let addr = gateway.addr();
        listener(&gateway).unwrap();
        let conflict = Gateway::start(GatewayConfig {
            listen: addr,
            ..Default::default()
        })
        .await
        .err()
        .unwrap();
        let failure = gateway_failure(&conflict, addr.port());
        assert_eq!(failure.code, Code::GatewayPortTaken);
        assert_eq!(failure.params["port"], addr.port());
        listener(&gateway).unwrap();
        gateway.close_listener();
        assert_eq!(listener(&gateway).unwrap_err().coded.code, Code::GatewayOpenFailed);
        gateway.shutdown().await;
    }

    #[test]
    fn a_bind_hint_alone_does_not_prove_contention() {
        let denied = Error::Gateway("cannot listen: access denied (os error 10013) (is another program using this port?)".into());
        assert_eq!(gateway_failure(&denied, 10048).code, Code::GatewayOpenFailed);
        for n in [98, 10048] {
            assert_eq!(
                gateway_failure(&Error::Gateway(format!("(os error {n})")), 1).code,
                Code::GatewayPortTaken
            );
        }
    }

    #[test]
    fn known_unsupported_card_is_distinct_from_unreadable_or_low_memory_hardware() {
        let dir = tempfile::tempdir().unwrap();
        let adapter = basalt::BasaltAdapter::new(plinth_engines::Library::new(dir.path()));
        let mut hw = HardwareFacts {
            ram_free_bytes: Some(1),
            ..Default::default()
        };
        specialist(&adapter, &hw).unwrap();
        hw.gpus.push(plinth_engines::GpuFacts {
            name: "test".into(),
            vendor: plinth_engines::GpuVendor::Nvidia,
            compute_capability: None,
            driver_version: None,
            vram_total_mib: 1,
            vram_free_mib: Some(0),
            uuid: None,
        });
        specialist(&adapter, &hw).unwrap();
        hw.gpus[0].compute_capability = Some((8, 9));
        assert_eq!(specialist(&adapter, &hw).unwrap_err().coded.code, Code::QengUnsupported);
        let ada = hw.gpus[0].clone();
        hw.gpus[0].compute_capability = Some((12, 0));
        specialist(&adapter, &hw).unwrap();
        hw.gpus.insert(0, ada);
        specialist(&adapter, &hw).unwrap();
    }

    #[test]
    fn runtime_advice_checks_the_actual_folder_and_skips_conversion_tools() {
        let dir = tempfile::tempdir().unwrap();
        let build = InstalledBuild {
            build: BuildRef {
                engine: EngineId::Basalt,
                version: "test".into(),
                backend: Backend::Cuda13,
            },
            root: dir.path().into(),
            bin_dir: dir.path().into(),
            server_exe: dir.path().join("basalt.exe"),
            mode: InstallMode::Referenced,
            commit: None,
            components: Default::default(),
        };
        let absent = basalt::missing_cuda_runtime(&build);
        assert!(absent.contains(&"nvblas64_13.dll".to_string()));
        assert!(missing_runtime(EngineId::Strata, std::slice::from_ref(&build)).is_empty());
        for name in &absent {
            std::fs::write(dir.path().join(name), b"fixture").unwrap();
        }
        assert!(missing_runtime(EngineId::Basalt, std::slice::from_ref(&build)).is_empty());
        std::fs::remove_file(dir.path().join("nvblas64_13.dll")).unwrap();
        if cfg!(windows) {
            assert_eq!(missing_runtime(EngineId::Basalt, &[build]), ["nvblas64_13.dll"]);
        }
    }

    #[test]
    fn engine_error_codes_survive_and_diagnostics_are_cleaned_before_clipping() {
        diag::track_secret("fictional-launch-secret");
        for (line, code) in [
            ("CUDA out of memory", Code::StartOutOfMemory),
            ("unknown model architecture", Code::StartUnknownArch),
            ("address already in use", Code::StartPortInUse),
            ("unexpected status", Code::StartFailed),
        ] {
            let err = Error::StartFailed {
                reason: "exited --api-key hidden123 https://example.test/?sig=private".into(),
                log_tail: format!("error: {line} fictional-launch-secret /home/somebody/log Authorization: Bearer abc"),
                run_dir: Some(r"C:\Users\someone\runs".into()),
            };
            let failure = redacted(super::super::errors::from_engines(&err));
            assert_eq!(failure.coded.code, code);
            let json = failure.plain();
            assert!(json.contains(line));
            for value in ["hidden123", "private", "somebody", "someone", "fictional-launch-secret", "abc"] {
                assert!(!json.contains(value), "{json}");
            }
        }
    }
}
