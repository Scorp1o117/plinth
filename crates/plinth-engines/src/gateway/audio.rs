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
        g.start_recording(Inference::Audio, 0, None);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autoload::{AutoLoadAnswer, AutoLoadAsk};
    use crate::manage::{BoxFut, LibraryModel, LoadOutcome, LoadRequest};
    use std::result::Result;

    #[derive(Default)]
    struct SwitchChecks(Mutex<Vec<u64>>);

    impl Management for SwitchChecks {
        fn auto_load(&self, ask: AutoLoadAsk) -> BoxFut<'_, AutoLoadAnswer> {
            self.0.lock().unwrap().push(ask.others_in_flight);
            Box::pin(async { AutoLoadAnswer::NotApplicable })
        }

        fn list_models(&self) -> BoxFut<'_, Result<Vec<LibraryModel>, ManageError>> {
            unreachable!()
        }
        fn load(&self, _: LoadRequest) -> BoxFut<'_, Result<LoadOutcome, ManageError>> {
            unreachable!()
        }
        fn stop(&self) -> BoxFut<'_, Result<(), ManageError>> {
            unreachable!()
        }
        fn load_state(&self) -> Value {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn audio_upload_counts_for_metrics_but_not_for_text_switches() {
        let gw = Gateway::start(GatewayConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        })
        .await
        .unwrap();
        let checks = Arc::new(SwitchChecks::default());
        gw.set_management(Some(checks.clone()));
        let metrics = MetricsService::start(metrics::MetricsConfig {
            gpu: metrics::GpuMode::Off,
            probe_engine: false,
            ..Default::default()
        })
        .unwrap();
        gw.set_metrics(Some(metrics.clone()));
        let host = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = host.local_addr().unwrap().port();
        gw.set_audio_hosts(Some(port), Some(port)).unwrap();

        let post = |path: &str, body| {
            let req = Request::post(path)
                .header(header::HOST, "127.0.0.1")
                .body(body)
                .unwrap();
            handle(State(gw.state.clone()), ConnectInfo(gw.addr()), req)
        };
        let pending =
            || Body::from_stream(futures_util::stream::pending::<std::io::Result<Bytes>>());
        let chat = "/v1/chat/completions";
        let switch = || post(chat, Body::from(r#"{"model":"other"}"#));

        // Poll up to the body read. Dropping a pending request simulates a cancelled upload.
        let last_text = || gw.state.activity.lock().unwrap().last_text;
        let before_upload = last_text();
        let mut audio = Box::pin(post("/v1/audio/speech", pending()));
        assert!(futures_util::poll!(&mut audio).is_pending());
        assert_eq!(gw.activity().in_flight, 1);
        assert_eq!(metrics.live_requests().len(), 1);
        assert_eq!(gw.text_activity().in_flight, 0);
        assert_eq!(last_text(), before_upload);
        switch().await;
        let mut text = Box::pin(post(chat, pending()));
        assert!(futures_util::poll!(&mut text).is_pending());
        assert_eq!(gw.activity().in_flight, 2);
        switch().await;
        drop(text);
        switch().await;
        let after_switch = last_text();
        drop(audio);
        assert_eq!(last_text(), after_switch);
        assert_eq!(gw.activity().in_flight, 0);
        assert!(metrics.live_requests().is_empty());
        assert_eq!(
            metrics.recent_requests(1)[0].result,
            RequestResult::Cancelled
        );
        assert_eq!(*checks.0.lock().unwrap(), [0, 1, 0]);

        // An upload error also runs the guard, without resetting the idle timer.
        let broken = Body::from_stream(futures_util::stream::once(async {
            Err::<Bytes, _>(std::io::Error::other("broken upload"))
        }));
        assert_eq!(post("/v1/audio/transcriptions", broken).await.status(), 413);
        assert_eq!(last_text(), after_switch);
        assert_eq!(gw.activity().in_flight, 0);
        assert_eq!(gw.text_activity().in_flight, 0);
        assert!(metrics.live_requests().is_empty());
        assert_eq!(metrics.recent_requests(1)[0].result, RequestResult::Error);
        metrics.shutdown();
        gw.shutdown().await;
    }
}
