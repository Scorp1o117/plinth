//! Host-only single turn. The transport may start
//! exactly one POST and must return before waiting for the response.
use super::super::{chat::CHAT_COMPLETIONS, diag};
use super::{check_raw_url, read_binding, Binding, Profile, Result, SecretStore, STALE, STORE};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio::sync::watch;

const CANCELLED: &str = "byok_cancelled";
const FAILED: &str = "byok_request_failed";

mod window;
#[cfg(not(test))]
pub(crate) use window::listing_lifecycle;

struct Session {
    generation: watch::Sender<u64>,
    #[cfg(test)]
    gate: super::gate::Gate,
    #[cfg(test)]
    store: plinth_runtime::secrets::MemorySecrets,
}

// No Clone, Debug, Deserialize or IPC representation. Confirmation consumes the
// host's own immutable snapshot, never a second copy supplied by the caller.
struct Turn<'a> {
    session: &'a Session,
    generation: u64,
    expires: Instant,
    target: Profile,
    endpoint: String,
    text: String,
}

// Only called under the same credential gate as save and delete.
fn checked(store: &dyn SecretStore, selected: &Profile, text: &str) -> Result<Binding> {
    let binding = read_binding(store)?.ok_or(STALE)?;
    let active = &binding.profile;
    if active.key_ref != selected.key_ref || active.base_url != selected.base_url || active.model != selected.model {
        return Err(STALE);
    }
    check_raw_url(&active.base_url)?;
    if text.contains(&binding.api_key) {
        return Err(super::INVALID);
    }
    Ok(binding)
}

impl Session {
    #[cfg(not(test))]
    fn new() -> Self {
        Self { generation: watch::channel(0).0 }
    }

    fn locked<T>(&self, op: impl FnOnce(&dyn SecretStore) -> Result<T>) -> Result<T> {
        #[cfg(not(test))]
        {
            super::with_store(op)
        }
        #[cfg(test)]
        {
            self.gate.run(|| op(&self.store))
        }
    }

    // Starting a new preview, switching away and cancelling all retire old results.
    fn invalidate(&self) -> Result<u64> {
        let mut next = None;
        self.generation.send_modify(|generation| {
            next = generation.checked_add(1);
            if let Some(value) = next {
                *generation = value;
            }
        });
        next.ok_or(STORE)
    }

    fn prepare(&self, selected: &Profile, text: String) -> Result<Turn<'_>> {
        let generation = self.invalidate()?;
        if text.trim().is_empty() {
            return Err(super::INVALID);
        }
        let target = self.locked(|store| Ok(checked(store, selected, &text)?.profile))?;
        // Same bare-origin default and single trailing slash rule as describeService.
        let url = reqwest::Url::parse(&target.base_url).map_err(|_| super::INVALID)?;
        let base = url.as_str().strip_suffix('/').unwrap_or(url.as_str());
        let endpoint = if url.path() == "/" {
            format!("{base}{CHAT_COMPLETIONS}")
        } else {
            format!("{base}{}", CHAT_COMPLETIONS.strip_prefix("/v1").ok_or(FAILED)?)
        };
        Ok(Turn {
            session: self,
            generation,
            expires: Instant::now() + Duration::from_secs(60),
            target,
            endpoint,
            text,
        })
    }
}

impl Turn<'_> {
    fn current(&self) -> Result<watch::Ref<'_, u64>> {
        let generation = self.session.generation.borrow();
        if *generation != self.generation {
            return Err(CANCELLED);
        }
        Ok(generation)
    }

    fn send<Wait>(
        self,
        confirm: impl FnOnce(&str, &str, &str) -> bool,
        post_once: impl FnOnce(&str, &str, &[u8]) -> Result<Wait>,
    ) -> Result<String>
    where
        Wait: FnOnce() -> Result<(u16, Vec<u8>)>,
    {
        drop(self.current()?);
        if Instant::now() >= self.expires {
            return Err(STALE);
        }
        if !confirm(&self.endpoint, &self.target.model, &self.text) {
            return Err(CANCELLED);
        }
        let body = serde_json::to_vec(&json!({
            "model": self.target.model, "stream": false,
            "messages": [{"role": "user", "content": self.text}]
        }))
        .map_err(|_| FAILED)?;

        let wait = self.session.locked(|store| {
            let binding = checked(store, &self.target, &self.text)?;
            // Serialize cancellation against the handoff. Do not hold either lock
            // across response latency. No retry, redirect or fallback.
            let _active = self.current()?;
            if Instant::now() >= self.expires {
                return Err(STALE);
            }
            post_once(&self.endpoint, &binding.api_key, &body).map_err(|_| FAILED)
        })?;

        // Check registered secrets without filtering ordinary user-facing content.
        // Recheck both generation and binding before publishing even an error.
        let response = wait();
        drop(self.current()?);
        let response = response.and_then(|(status, bytes)| {
            if status != 200 {
                return Err(FAILED);
            }
            let reply: Value = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
            let message = &reply["choices"][0]["message"];
            let answer = message["content"].as_str().ok_or(FAILED)?;
            if message["role"] != "assistant" || diag::contains_known_secret(answer) {
                return Err(FAILED);
            }
            Ok(answer.to_owned())
        });
        self.session.locked(|store| {
            let _active = self.current()?;
            let latest = checked(store, &self.target, &self.text)?;
            let answer = response.map_err(|_| FAILED)?;
            // Short credentials are deliberately absent from the diagnostics registry.
            if answer.contains(&latest.api_key) {
                return Err(FAILED);
            }
            Ok(answer)
        })
    }
}

mod https;

#[cfg(test)]
mod tests;
