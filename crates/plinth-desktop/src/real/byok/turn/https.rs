//! One direct HTTPS request. The caller runs this synchronous boundary on a
//! dedicated blocking worker, never on a WebView or async executor thread.
use super::{Result, Turn, CANCELLED, FAILED};
use reqwest::{Client, Response, Url};
use std::future::{poll_fn, Future};
use std::task::Poll;
use std::time::Duration;

pub(super) mod models;

const LIMIT: usize = 1024 * 1024;

#[cfg(test)]
thread_local! {
    // Set only by one loopback integration test and consumed by the next client on this thread.
    // Hostname verification and the production root store stay untouched everywhere else.
    pub(super) static NEXT_TURN_CA: std::cell::Cell<Option<reqwest::Certificate>> = const { std::cell::Cell::new(None) };
}

fn builder() -> reqwest::ClientBuilder {
    // Plinth's TLS setup, default certificate and hostname verification. Fresh
    // HTTP/1 connection, no system proxy, automatic retries or redirects.
    let client = plinth_runtime::local_peer::client_builder()
        .https_only(true)
        .http1_only()
        .pool_max_idle_per_host(0)
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(8))
        .read_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(60));
    #[cfg(test)]
    if let Some(ca) = NEXT_TURN_CA.with(|slot| slot.take()) {
        return client.tls_certs_only([ca]);
    }
    client
}

pub(super) fn destination(endpoint: &str) -> Result<Url> {
    let url = Url::parse(endpoint).map_err(|_| FAILED)?;
    if url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.as_str() != endpoint
    {
        return Err(FAILED);
    }
    Ok(url)
}

async fn receive(mut response: Response, expected: &Url) -> Result<(u16, Vec<u8>)> {
    if response.url() != expected
        || response.status() != reqwest::StatusCode::OK
        || response.content_length().is_some_and(|size| size > LIMIT as u64)
    {
        return Err(FAILED);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| FAILED)? {
        if chunk.len() > LIMIT - bytes.len() {
            return Err(FAILED);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((200, bytes))
}

impl Turn<'_> {
    pub(super) fn send_https(self, confirm: impl FnOnce(&super::confirmation::Document) -> Option<Vec<u16>>) -> Result<String> {
        self.send_https_reply(confirm).map(|reply| reply.answer)
    }

    pub(super) fn send_https_reply(self, confirm: impl FnOnce(&super::confirmation::Document) -> Option<Vec<u16>>) -> Result<super::TurnReply> {
        let client = builder().build().map_err(|_| FAILED)?;
        self.dispatch_reply(client, confirm)
    }

    fn dispatch_reply(self, client: Client, confirm: impl FnOnce(&super::confirmation::Document) -> Option<Vec<u16>>) -> Result<super::TurnReply> {
        let expected = destination(&self.endpoint)?;
        let mut cancelled = self.session.generation.subscribe();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| FAILED)?;
        self.send_verified_reply(confirm, move |endpoint, key, body| {
            if endpoint != expected.as_str() {
                return Err(FAILED);
            }
            let request = client
                .post(expected.clone())
                .bearer_auth(key)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body.to_vec())
                .build()
                .map_err(|_| FAILED)?;
            if request.url() != &expected {
                return Err(FAILED);
            }
            // First poll commits the request to the client under both gates.
            // This is not evidence of a socket write. Never wait for DNS/TLS here.
            let mut pending = Box::pin(async move { client.execute(request).await });
            let first = runtime.block_on(poll_fn(|cx| Poll::Ready(pending.as_mut().poll(cx))));
            Ok(move || {
                let result = runtime.block_on(async move {
                    tokio::select! {
                        biased;
                        _ = cancelled.changed() => Err(CANCELLED),
                        result = async {
                            let response = match first {
                                Poll::Ready(result) => result,
                                Poll::Pending => pending.await,
                            }.map_err(|_| FAILED)?;
                            receive(response, &expected).await
                        } => result,
                    }
                });
                // An OS resolver already running on a blocking thread may outlive
                // the request. Do not join it on the cancellation/timeout path.
                runtime.shutdown_background();
                result
            })
        })
    }
}

#[cfg(test)]
impl Turn<'_> {
    // Test-only explicit-root client. This root belongs only to this client call;
    // the production root store and NEXT_TURN_CA are not read.
    pub(super) fn send_https_reply_with_root(
        self,
        confirm: impl FnOnce(&super::confirmation::Document) -> Option<Vec<u16>>,
        root_der: &[u8],
    ) -> Result<super::TurnReply> {
        let root = reqwest::Certificate::from_der(root_der).map_err(|_| FAILED)?;
        let client = plinth_runtime::local_peer::client_builder()
            .https_only(true)
            .http1_only()
            .pool_max_idle_per_host(0)
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(8))
            .read_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(60))
            .tls_certs_only([root])
            .build()
            .map_err(|_| FAILED)?;
        self.dispatch_reply(client, confirm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_exact_https_even_on_loopback() {
        for bad in [
            "http://127.0.0.1/v1",
            "http://[::1]/v1",
            "https://user@host.invalid/v1",
            "https://host.invalid/v1?q=x",
            "https://host.invalid/v1#x",
            "https://host.invalid/../v1",
            "https:host.invalid/a://v1",
        ] {
            assert!(destination(bad).is_err());
        }
        assert!(destination("https://example.invalid:9443/proxy/v1/chat/completions").is_ok());
    }
}

#[cfg(test)]
mod wire_tls;
