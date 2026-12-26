//! Read-only snapshot from the existing local Plinth gateway.

use super::{Snapshot, SnapshotSource};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::Duration;

const MAX_SNAPSHOT_BYTES: usize = 1 << 20;

pub struct GatewaySnapshot {
    inner: Option<(tokio::runtime::Runtime, reqwest::Client)>,
}

impl GatewaySnapshot {
    pub fn new() -> Self {
        let inner = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()
            .and_then(|runtime| {
                let client = plinth_runtime::local_peer::client_builder()
                    .timeout(Duration::from_secs(5))
                    .build()
                    .ok()?;
                Some((runtime, client))
            });
        Self { inner }
    }
}

impl SnapshotSource for GatewaySnapshot {
    fn load(&self) -> Result<Snapshot, ()> {
        let Some((runtime, client)) = self.inner.as_ref() else {
            return Err(());
        };
        let dir = plinth_runtime::settings::data_dir().map_err(|_| ())?;
        let port = plinth_runtime::settings::configured_gateway_port();
        let settings = std::fs::read(dir.join("settings.json")).unwrap_or_default();
        let origin = format!("http://127.0.0.1:{port}");
        let body = runtime.block_on(async {
            let response = match plinth_runtime::local_token::read_for_user() {
                Ok(Some(token)) => plinth_runtime::local_peer::send_signed(
                    client,
                    &origin,
                    &token,
                    reqwest::Method::GET,
                    "/v1/models",
                    None,
                    |request| request.timeout(Duration::from_secs(5)),
                )
                .await
                .map_err(|_| ())?,
                Ok(None) => client
                    .get(format!("{origin}/v1/models"))
                    .timeout(Duration::from_secs(5))
                    .send()
                    .await
                    .map_err(|_| ())?,
                Err(_) => return Err(()),
            };
            if response.status() != reqwest::StatusCode::OK {
                return Err(());
            }
            if response
                .content_length()
                .is_some_and(|length| length > MAX_SNAPSHOT_BYTES as u64)
            {
                return Err(());
            }
            let bytes = response.bytes().await.map_err(|_| ())?;
            if bytes.len() > MAX_SNAPSHOT_BYTES {
                return Err(());
            }
            Ok(bytes)
        })?;
        decode_snapshot(port, &settings, &body)
    }
}

fn decode_snapshot(port: u16, settings: &[u8], body: &[u8]) -> Result<Snapshot, ()> {
    if body.len() > MAX_SNAPSHOT_BYTES {
        return Err(());
    }
    let value: Value = serde_json::from_slice(body).map_err(|_| ())?;
    let mut hasher = Sha256::new();
    hasher.update(b"plinth-mcp-stdio-v1");
    hasher.update(port.to_le_bytes());
    hasher.update((settings.len() as u64).to_le_bytes());
    hasher.update(settings);
    hasher.update(body);
    let fingerprint: [u8; 32] = hasher.finalize().into();
    Ok(Snapshot { value, fingerprint })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn snapshot_fingerprint_tracks_port_settings_and_raw_body() {
        let body = serde_json::to_vec(&json!({
            "object": "list",
            "data": [{ "id": "demo/model", "architecture": { "input_modalities": ["text"] } }]
        }))
        .unwrap();
        let base = decode_snapshot(17870, b"{\"gateway_port\":17870}", &body).unwrap();
        assert_eq!(base.value["data"][0]["id"], "demo/model");
        let same = decode_snapshot(17870, b"{\"gateway_port\":17870}", &body).unwrap();
        assert_eq!(base.fingerprint, same.fingerprint);
        assert_ne!(base.fingerprint, decode_snapshot(17871, b"{\"gateway_port\":17870}", &body).unwrap().fingerprint);
        assert_ne!(base.fingerprint, decode_snapshot(17870, b"{\"gateway_port\":17871}", &body).unwrap().fingerprint);
        let changed = serde_json::to_vec(&json!({ "object": "list", "data": [{ "id": "changed" }] })).unwrap();
        assert_ne!(base.fingerprint, decode_snapshot(17870, b"{\"gateway_port\":17870}", &changed).unwrap().fingerprint);
        assert!(decode_snapshot(17870, b"", b"not json").is_err());
        assert!(decode_snapshot(17870, b"", &vec![b' '; MAX_SNAPSHOT_BYTES + 1]).is_err());
    }
}
