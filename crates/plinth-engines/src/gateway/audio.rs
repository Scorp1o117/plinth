//! Audio sidecars are independent of the active text engine and the instance registry.
use super::*;

pub(super) struct AudioHosts {
    transcriptions: Option<u16>,
    speech: Option<u16>,
    http: reqwest::Client,
}

impl Gateway {
    /// Atomically publish the ports of trusted audio hosts on 127.0.0.1. The caller owns
    /// their lifetime and must detach them before releasing the ports. Pass two `None`s
    /// to restore the default routes. This never starts a host or changes the text backend.
    pub fn set_audio_hosts(&self, transcriptions: Option<u16>, speech: Option<u16>) -> Result<()> {
        let listen = self.addr().port();
        if [transcriptions, speech]
            .into_iter()
            .flatten()
            .any(|p| p == 0 || p == listen)
        {
            return Err(Error::Gateway(
                "audio requires a nonzero port distinct from the gateway".into(),
            ));
        }
        let hosts = if transcriptions.is_none() && speech.is_none() {
            None
        } else {
            // The general inference client permits redirects. Audio must stay on this host
            // even if the process listening on the configured port responds with a redirect.
            let http = crate::download::http_client_builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .build()
                .map_err(|e| Error::Gateway(e.to_string()))?;
            Some(Arc::new(AudioHosts {
                transcriptions,
                speech,
                http,
            }))
        };
        *self.state.audio.write().unwrap() = hosts;
        Ok(())
    }
}

impl AudioHosts {
    pub(super) async fn forward(
        self: Arc<Self>,
        mut g: LogGuard,
        path: &str,
        headers: &HeaderMap,
        body: Body,
        max_body: usize,
    ) -> Response {
        let port = match path {
            "/v1/audio/transcriptions" => self.transcriptions,
            "/v1/audio/speech" => self.speech,
            _ => unreachable!("only audio routes enter this handler"),
        };
        let Some(port) = port else {
            return unavailable(
                503,
                "no local audio host is configured for this route",
                &mut g,
            );
        };
        g.entry.backend_port = Some(port);
        g.start_recording(0, None);
        let bytes = match axum::body::to_bytes(body, max_body).await {
            Ok(b) => b,
            Err(_) => {
                return openai_error(
                    413,
                    Coded::new(Code::RequestTooLarge),
                    "the request is too large",
                    "request_too_large",
                    &mut g,
                )
            }
        };
        // A slow upload may outlive its host. Never silently retarget it to a replacement,
        // even one on the same port, or proxy back into the gateway after a rebind.
        let current =
            g.st.audio
                .read()
                .unwrap()
                .as_ref()
                .is_some_and(|h| Arc::ptr_eq(h, &self));
        let listen = g.st.listen.read().unwrap().port();
        if !current || port == listen {
            return unavailable(503, "the local audio host changed during upload", &mut g);
        }
        // Do not parse or rewrite model, voice, JSON or multipart data. Only Content-Type
        // (including the multipart boundary) crosses the gateway with the request body.
        let mut request = self.http.post(format!("http://127.0.0.1:{port}{path}"));
        if let Some(ct) = headers.get(header::CONTENT_TYPE) {
            request = request.header(header::CONTENT_TYPE, ct);
        }
        let up = match request.body(bytes).send().await {
            Ok(up) if !up.status().is_redirection() => up,
            _ => {
                return unavailable(
                    502,
                    "the local audio host did not answer or returned a redirect",
                    &mut g,
                )
            }
        };
        let status = up.status();
        let ct = up
            .headers()
            .get(header::CONTENT_TYPE)
            .cloned()
            .unwrap_or_else(|| HeaderValue::from_static("application/octet-stream"));
        let retry = up.headers().get(header::RETRY_AFTER).cloned();
        // Keep the usual stream lifetime and cancellation accounting, without a text usage tap.
        let stream = Box::pin(up.bytes_stream().map(|r| r.map_err(std::io::Error::other)));
        let mut response = stream_response(status, ct, stream, g);
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if let Some(value) = retry {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        response
    }
}

fn unavailable(status: u16, detail: &str, g: &mut LogGuard) -> Response {
    openai_error(
        status,
        Coded::new(Code::EngineUnavailable).with("detail", detail),
        detail,
        "engine_unavailable",
        g,
    )
}
