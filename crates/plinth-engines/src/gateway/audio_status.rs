//! Read-only audio route status for the desktop settings entry and IPC confirmation.
//!
//! This module only observes the route table maintained by `gateway::audio`; it does not
//! attach, launch, stop or re-pin any host, and it never exposes ports, pids, paths or
//! credentials. A route exists only after the audio layer has published (managed host) or
//! pinned (trusted external host) it, so presence is the gateway's own confirmation that
//! the fixed audio path is safe to target instead of the text engine.

use serde::Serialize;

use super::{AudioKind, Gateway};

fn path_for(kind: AudioKind) -> &'static str {
    match kind {
        AudioKind::Transcriptions => "/v1/audio/transcriptions",
        AudioKind::Speech => "/v1/audio/speech",
    }
}

/// Safe, read-only readiness snapshot for one audio route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AudioRouteStatus {
    /// The gateway holds an explicit route for this path.
    pub configured: bool,
    /// The route is published/pinned and may be used for requests. A missing route is
    /// `false`; managed routes leave the table when their process exits, and external
    /// routes are re-verified on every connection by the audio layer.
    pub ready: bool,
}

/// Safe, read-only readiness snapshot for both independent audio routes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AudioStatus {
    pub transcriptions: AudioRouteStatus,
    pub speech: AudioRouteStatus,
}

impl Gateway {
    fn audio_path_status(&self, kind: AudioKind) -> AudioRouteStatus {
        let path = path_for(kind);
        let configured = {
            let hosts = self.state.audio.read().unwrap_or_else(|p| p.into_inner());
            hosts.route(path).flatten().is_some()
        };
        AudioRouteStatus {
            configured,
            ready: configured,
        }
    }

    /// Whether the gateway currently holds an explicit route for exactly this audio kind.
    pub fn audio_route_configured(&self, kind: AudioKind) -> bool {
        self.audio_path_status(kind).configured
    }

    /// Read-only status of both audio routes. Never starts, stops or probes a host.
    pub fn audio_status(&self) -> AudioStatus {
        AudioStatus {
            transcriptions: self.audio_path_status(AudioKind::Transcriptions),
            speech: self.audio_path_status(AudioKind::Speech),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::GatewayConfig;

    #[tokio::test]
    async fn status_reads_never_connect_probe_or_attach_and_expose_only_route_flags() {
        use std::time::Duration;

        let gw = Gateway::start(GatewayConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        })
        .await
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        gw.set_audio_hosts(Some(port), None).unwrap();
        for _ in 0..64 {
            let status = gw.audio_status();
            assert!(status.transcriptions.configured && status.transcriptions.ready);
            assert!(!status.speech.configured && !status.speech.ready);
            assert!(gw.audio_route_configured(AudioKind::Transcriptions));
            assert!(!gw.audio_route_configured(AudioKind::Speech));
            let raw = serde_json::to_value(&status).unwrap();
            let keys: std::collections::BTreeSet<_> = raw.as_object().unwrap().keys().cloned().collect();
            assert_eq!(keys, ["speech", "transcriptions"].into_iter().map(String::from).collect());
            let row = raw["transcriptions"].as_object().unwrap();
            let row_keys: std::collections::BTreeSet<_> = row.keys().cloned().collect();
            assert_eq!(row_keys, ["configured", "ready"].into_iter().map(String::from).collect());
        }
        // Read-only queries must not open a connection or start/probe the attached host.
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept()).await.is_err(),
            "audio status queries must not connect to the host or attach anything"
        );
        gw.set_audio_hosts(None, None).unwrap();
        assert!(!gw.audio_route_configured(AudioKind::Transcriptions));
        gw.shutdown().await;
    }

    #[tokio::test]
    async fn status_reports_only_explicit_audio_routes_without_exposing_details() {
        let gw = Gateway::start(GatewayConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        })
        .await
        .unwrap();
        let empty = gw.audio_status();
        assert!(!empty.transcriptions.configured);
        assert!(!empty.transcriptions.ready);
        assert!(!empty.speech.configured);
        assert!(!empty.speech.ready);
        assert!(!gw.audio_route_configured(AudioKind::Transcriptions));

        let asr = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = asr.local_addr().unwrap().port();
        gw.set_audio_hosts(Some(port), None).unwrap();
        let one = gw.audio_status();
        assert!(one.transcriptions.configured && one.transcriptions.ready);
        assert!(!one.speech.configured && !one.speech.ready);
        assert!(gw.audio_route_configured(AudioKind::Transcriptions));
        assert!(!gw.audio_route_configured(AudioKind::Speech));

        gw.set_audio_hosts(None, None).unwrap();
        assert!(!gw.audio_route_configured(AudioKind::Transcriptions));
        gw.shutdown().await;
    }
}
