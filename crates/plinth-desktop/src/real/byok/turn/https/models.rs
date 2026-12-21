//! Host-only, one-shot discovery for the saved OpenAI-compatible slot.
//! Use a dedicated Session per picker, independent of Chat turns. No IPC.
use super::super::super::preview_profile;
use super::super::{checked, diag, Profile, Session, STALE};
use super::{builder, destination, receive, Result, Url, CANCELLED, FAILED, LIMIT};
use serde_json::Value;
use std::future::{poll_fn, Future};
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

pub(in super::super) struct Listing {
    session: Arc<Session>,
    generation: u64,
    expires: Instant,
    target: Profile,
    endpoint: Url,
}

impl Session {
    pub(in super::super) fn prepare_models(self: &Arc<Self>, key_ref: &str) -> Result<Listing> {
        let generation = self.invalidate()?;
        let target = self.locked(|store| preview_profile(store, key_ref))?;
        // Match describeService: add /v1 only to a bare origin.
        let url = Url::parse(&target.base_url).map_err(|_| FAILED)?;
        let base = url.as_str().strip_suffix('/').unwrap_or(url.as_str());
        let suffix = if url.path() == "/" {
            "/v1/models"
        } else {
            "/models"
        };
        let endpoint = destination(&format!("{base}{suffix}"))?;
        Ok(Listing {
            session: self.clone(),
            generation,
            expires: Instant::now() + Duration::from_secs(60),
            target,
            endpoint,
        })
    }
}

impl Listing {
    // Blocking worker only. The host supplies the confirmation callback, never
    // a renderer-provided decision. Consuming self prevents ticket replay.
    pub(in super::super) fn list_models(self, confirm: impl FnOnce(&str) -> bool) -> Result<Value> {
        self.run(confirm, Duration::from_secs(60), |client, request| async move {
            let expected = request.url().clone();
            let response = client.execute(request).await.map_err(|_| FAILED)?;
            receive(response, &expected).await
        })
    }

    fn current(&self) -> Result<tokio::sync::watch::Ref<'_, u64>> {
        let generation = self.session.generation.borrow();
        if *generation != self.generation {
            return Err(CANCELLED);
        }
        Ok(generation)
    }

    fn run<F>(
        self,
        confirm: impl FnOnce(&str) -> bool,
        timeout: Duration,
        transport: impl FnOnce(reqwest::Client, reqwest::Request) -> F,
    ) -> Result<Value>
    where
        F: Future<Output = Result<(u16, Vec<u8>)>>,
    {
        drop(self.current()?);
        if Instant::now() >= self.expires {
            return Err(STALE);
        }
        if !confirm(self.endpoint.as_str()) {
            return Err(CANCELLED);
        }
        #[cfg(test)]
        let builder = || {
            let client = builder();
            match tests::NEXT_CA.take() {
                Some(ca) => client.tls_certs_only([ca]).timeout(Duration::from_secs(8)),
                None => client,
            }
        };
        let client = builder().build().map_err(|_| FAILED)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| FAILED)?;
        let mut cancelled = self.session.generation.subscribe();
        let (first, pending) = self.session.locked(|store| {
            let binding = checked(store, &self.target, "")?;
            let request = client
                .get(self.endpoint.clone())
                .bearer_auth(&binding.api_key)
                .build()
                .map_err(|_| FAILED)?;
            if request.url() != &self.endpoint {
                return Err(FAILED);
            }
            let _active = self.current()?;
            if Instant::now() >= self.expires {
                return Err(STALE);
            }
            let mut pending = Box::pin(transport(client, request));
            let first = runtime.block_on(poll_fn(|cx| Poll::Ready(pending.as_mut().poll(cx))));
            Ok((first, pending))
        })?;
        // Never hold the credential or generation guard while waiting.
        let result = runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = cancelled.changed() => Err(CANCELLED),
                _ = tokio::time::sleep(timeout) => Err(FAILED),
                result = async {
                    match first {
                        Poll::Ready(result) => result,
                        Poll::Pending => pending.await,
                    }
                } => result,
            }
        });
        runtime.shutdown_background();
        drop(self.current()?);
        let (200, bytes) = result.map_err(|_| FAILED)? else {
            return Err(FAILED);
        };
        if bytes.len() > LIMIT {
            return Err(FAILED);
        }
        // Only project IDs. Never forward arbitrary provider metadata or errors.
        // The shared UI parser still owns ID validation, ordering and deduplication.
        let mut payload: Value = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
        if !payload["error"].is_null() {
            return Err(FAILED);
        }
        let mut data = payload.get_mut("data").ok_or(FAILED)?.take();
        let rows = data.as_array_mut().ok_or(FAILED)?;
        for row in rows.iter_mut() {
            let id = row["id"].as_str().ok_or(FAILED)?;
            if diag::contains_known_secret(id) {
                return Err(FAILED);
            }
            row.as_object_mut().ok_or(FAILED)?.retain(|name, _| name == "id");
        }
        self.session.locked(|store| {
            let latest = checked(store, &self.target, "")?;
            let _active = self.current()?;
            for row in rows {
                if row["id"].as_str().ok_or(FAILED)?.contains(&latest.api_key) {
                    return Err(FAILED);
                }
            }
            Ok(())
        })?;
        let mut reply = serde_json::Map::new();
        reply.insert("data".into(), data);
        Ok(Value::Object(reply))
    }
}

pub(in super::super) mod tickets;

#[cfg(test)]
mod tests;
