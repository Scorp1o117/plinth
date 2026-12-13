//! `plinth status` and `plinth stop`: ask the gateway that `plinth run`, `plinth serve` or `plinth gateway` started in
//! another process how it is doing, and stop it. They use the gateway's management API (`/plinth/v1/status`,
//! `/plinth/v1/stop`, `/plinth/v1/shutdown`) on this PC only. Each request proves that it comes from the Windows user who runs
//! Plinth, with the local management token (read from Credential Manager, never printed and never sent): the gateway has to prove
//! the same first, see [`plinth_runtime::local_peer`]. **No key goes to a local address**, so a program in the middle finds none.
//! Nothing new listens for them: the gateway already serves these routes.
//!
//! Also here: what `run`, `serve` and `gateway` use to say they are ready and to stop on request.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::Args;
use plinth_engines::gateway::Gateway;
use serde_json::{json, Value};
use tokio::sync::Notify;

use crate::out::{self, exit};

type Res<T> = Result<T, Box<dyn std::error::Error>>;


#[derive(Args)]
pub struct StatusArgs {
    /// Gateway base address. Must be this PC (127.0.0.1, ::1 or localhost). Default: the gateway port in the shared settings.json
    /// (17870 unless changed in the desktop app), which is where the desktop app's gateway listens too.
    #[arg(long)]
    url: Option<String>,
    /// Accepted and ignored. This command only talks to a gateway on this PC, and it proves itself with the local management
    /// token of your Windows user (the token is not sent either); a management key is never sent to a local address. The option
    /// stays so that scripts that set it (or PLINTH_MANAGEMENT_KEY) keep working.
    #[arg(long, env = "PLINTH_MANAGEMENT_KEY", hide_env_values = true)]
    #[allow(dead_code)]
    key: Option<String>,
}

#[derive(Args)]
pub struct StopArgs {
    /// Gateway base address. Must be this PC (127.0.0.1, ::1 or localhost). Default: the gateway port in the shared settings.json
    /// (17870 unless changed in the desktop app), which is where the desktop app's gateway listens too.
    #[arg(long)]
    url: Option<String>,
    /// Accepted and ignored. This command only talks to a gateway on this PC, and it proves itself with the local management
    /// token of your Windows user (the token is not sent either); a management key is never sent to a local address. The option
    /// stays so that scripts that set it (or PLINTH_MANAGEMENT_KEY) keep working.
    #[arg(long, env = "PLINTH_MANAGEMENT_KEY", hide_env_values = true)]
    #[allow(dead_code)]
    key: Option<String>,
    /// Unload the model only: the gateway (and `plinth serve`) keeps running with no model.
    #[arg(long)]
    model_only: bool,
    /// Seconds to wait until the gateway no longer answers.
    #[arg(long, default_value_t = 60)]
    wait_secs: u64,
}

fn runtime() -> Res<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread().enable_all().build()?)
}

/// A client for a gateway on this PC: no proxy, and no redirect is followed (a redirect would send what the request carries
/// to another address, and a gateway does not redirect).
pub fn client(timeout: Duration) -> Res<reqwest::Client> {
    Ok(plinth_runtime::local_peer::client_builder().timeout(timeout).build()?)
}

/// `http://127.0.0.1:17870`: the clean origin of a gateway on this PC, built from what the user passed. Only `http`, a
/// loopback host (`localhost`, `127.x.x.x`, `[::1]`), an optional port, and at most a bare `/` are accepted. A user name or
/// password, a path, a query or a fragment is refused, because this address receives the management key and the local
/// management token, and because error messages repeat it. A refusal says which part is wrong and never repeats the input.
pub fn local_base(raw: &str) -> Res<String> {
    let bad = |what: &str| out::usage(format!("--url: {what}. Use a plain address of this PC, like http://127.0.0.1:17870 (the input is not repeated here)."));
    let u = reqwest::Url::parse(raw.trim()).map_err(|_| bad("this is not an address (expected http://127.0.0.1:<port>)"))?;
    if u.scheme() != "http" {
        return Err(bad("the scheme must be http"));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(bad("it must not contain a user name or password"));
    }
    let host = u.host_str().unwrap_or("").trim_matches(['[', ']']);
    let local = host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !local {
        return Err(bad("the host must be this PC (127.0.0.1, ::1 or localhost); plinth status, stop and bench only talk to a gateway on this PC"));
    }
    if !matches!(u.path(), "" | "/") {
        return Err(bad("it must not have a path"));
    }
    if u.query().is_some() {
        return Err(bad("it must not have a query (?...)"));
    }
    if u.fragment().is_some() {
        return Err(bad("it must not have a fragment (#...)"));
    }
    let port = u.port_or_known_default().unwrap_or(80);
    let host = if host.contains(':') { format!("[{host}]") } else { host.to_ascii_lowercase() };
    Ok(format!("http://{host}:{port}"))
}

/// Sends a request to the gateway at `base` (a cleaned [`local_base`]): the gateway proves first that it knows the local management
/// token of this Windows user (read from Windows Credential Manager; it is never sent), then the request goes out with a proof of
/// its own, bound to this one request. If the program at that address cannot prove it, nothing else is sent to it. No key goes
/// with the request: the gateway admits the proof on this PC without one.
pub async fn send_signed(c: &reqwest::Client, base: &str, method: reqwest::Method, target: String, body: Option<&Value>) -> Result<reqwest::Response, plinth_runtime::local_peer::PeerError> {
    use plinth_runtime::local_peer::{self, PeerError};
    let token = match plinth_runtime::local_token::read_for_user() {
        Ok(Some(t)) => t,
        Ok(None) => return Err(PeerError::Local("there is no local management token for this Windows user yet: start Plinth (the app, or `plinth serve`) once as this user".into())),
        Err(e) => return Err(PeerError::Local(format!("the local management token cannot be read from {}: {e}", plinth_runtime::secrets::STORE_NAME))),
    };
    local_peer::send_signed(c, base, &token, method, &target, body, |rb| rb).await
}

/// A [`PeerError`](plinth_runtime::local_peer::PeerError) as the command line reports it. A connection that failed is for the
/// caller to look at first (see `is_down`).
pub fn peer_error(e: plinth_runtime::local_peer::PeerError) -> Box<dyn std::error::Error> {
    use plinth_core::msg::{Code, Coded};
    use plinth_runtime::local_peer::PeerError;
    match e {
        PeerError::Unverified(why) => {
            let message = format!("Something else is listening on that port: the program that answers there did not prove that it is Plinth ({why}). Nothing was sent to it except the check itself. Close that program, or use the gateway port that Plinth uses.");
            Box::new(out::CliError::new(Coded::new(Code::LocalPeerUnverified), message))
        }
        PeerError::Refused { status, body } => out::api_error(status, &body, "the gateway refused the request"),
        PeerError::Local(m) => Box::new(out::CliError::new(Coded::new(Code::LocalTokenRequired), m)),
        PeerError::Transport(e) => Box::new(e),
    }
}

/// A read of the gateway at `base`, `target` being the path and query. With a local management token on this PC it carries a proof like
/// every other request (the gateway then needs no key, and none is sent). Without one (the app never ran as this user) it is a
/// plain request, which a gateway that is not in remote mode answers as well.
pub async fn read(c: &reqwest::Client, base: &str, target: &str) -> Result<reqwest::Response, plinth_runtime::local_peer::PeerError> {
    use plinth_runtime::local_peer::{self, PeerError};
    match plinth_runtime::local_token::read_for_user() {
        Ok(Some(token)) => local_peer::send_signed(c, base, &token, reqwest::Method::GET, target, None, |rb| rb).await,
        _ => c.get(format!("{base}{target}")).send().await.map_err(PeerError::Transport),
    }
}

/// The token for a gateway this process hosts: read, or created on the first start. When it cannot be had, the gateway still
/// serves models and answers reads, but everything that changes something through the management API (`plinth stop`
/// included) is off for this run. The cause is a note on stderr, not the token.
pub fn hosted_local_token() -> Option<plinth_runtime::local_token::LocalToken> {
    match plinth_runtime::local_token::load_or_create_for_user() {
        Ok(t) => Some(t),
        Err(e) => {
            out::note(format!("No local management token ({e}): `plinth stop` and other changes through the management API are off for this run."));
            None
        }
    }
}

fn is_down(e: &reqwest::Error) -> bool {
    e.is_connect() || e.is_timeout()
}

pub fn status(a: StatusArgs) -> Res<u8> {
    let base = local_base(&a.url.clone().unwrap_or_else(plinth_runtime::settings::default_gateway_url))?;
    runtime()?.block_on(async move {
        let c = client(Duration::from_secs(10))?;
        let r = match read(&c, &base, "/plinth/v1/status").await {
            Ok(r) => r,
            Err(plinth_runtime::local_peer::PeerError::Transport(e)) if is_down(&e) => {
                if out::json() {
                    out::print_json(json!({ "running": false, "url": base, "reason": e.to_string() }))?;
                } else {
                    println!("Nothing answers at {base} ({e}).");
                }
                return Ok(exit::MISSING);
            }
            Err(e) => return Err(peer_error(e)),
        };
        let code = r.status();
        let body: Value = r.json().await.unwrap_or(Value::Null);
        if !code.is_success() {
            return Err(out::api_error(code.as_u16(), &body, "the gateway refused the status request"));
        }
        if out::json() {
            let mut v = body;
            v["running"] = json!(true);
            v["url"] = json!(base);
            out::print_json(v)?;
            return Ok(exit::OK);
        }
        let m = &body["model"];
        println!("Gateway at {base}: up {} s, pid {}, listening on {}", body["uptime_secs"], body["pid"], body["listen"].as_str().unwrap_or("?"));
        match m["state"].as_str() {
            Some(state) if state != "stopped" && state != "idle" => println!(
                "  model: {} on {} (engine pid {}), state {state}, {} request(s) in flight, {} served",
                m["alias"].as_str().unwrap_or("?"),
                m["engine"].as_str().unwrap_or("?"),
                m["pid"],
                m["requests_in_flight"],
                m["requests_total"],
            ),
            _ => println!("  no model is loaded"),
        }
        if body["remote"]["enabled"].as_bool().unwrap_or(false) {
            println!("  remote access is ON");
        }
        if let Some(line) = crate::remote::exemption_status_line(
            body["remote"]["enabled"].as_bool().unwrap_or(false),
            body["lan"]["require_key"].as_bool().unwrap_or(false),
            body["remote"]["loopback_exempt"].as_bool().unwrap_or(false),
        ) {
            println!("  {line}");
        }
        Ok(exit::OK)
    })
}

pub fn stop(a: StopArgs) -> Res<u8> {
    let base = local_base(&a.url.clone().unwrap_or_else(plinth_runtime::settings::default_gateway_url))?;
    runtime()?.block_on(async move {
        let c = client(Duration::from_secs(30))?;
        let route = if a.model_only { "stop" } else { "shutdown" };
        let t = Instant::now();
        let r = match send_signed(&c, &base, reqwest::Method::POST, format!("/plinth/v1/{route}"), Some(&json!({}))).await {
            Ok(r) => r,
            Err(plinth_runtime::local_peer::PeerError::Transport(e)) if is_down(&e) => {
                if out::json() {
                    out::print_json(json!({ "stopped": false, "running": false, "url": base, "reason": e.to_string() }))?;
                } else {
                    println!("Nothing answers at {base} ({e}); nothing to stop.");
                }
                return Ok(exit::MISSING);
            }
            Err(e) => return Err(peer_error(e)),
        };
        let code = r.status();
        let body: Value = r.json().await.unwrap_or(Value::Null);
        if code.as_u16() == 501 && !a.model_only {
            // the desktop app hosts this gateway: it has no "end the program" hook, and the command line does not close the app
            let why = format!("the gateway at {base} belongs to the Plinth desktop app, which the command line does not close. Use `plinth stop --model-only` to unload its model, or close the app.");
            let e: Box<dyn std::error::Error> = Box::new(out::CliError::new(plinth_core::msg::Coded::new(plinth_core::msg::Code::StopFailed).with("detail", why.clone()), why));
            return Err(e);
        }
        if !code.is_success() {
            return Err(out::api_error(code.as_u16(), &body, "the gateway refused the stop request"));
        }
        let mut waited_ms = None;
        if !a.model_only {
            // the gateway answers until the process is gone: wait for that, so the port is free when this returns
            let deadline = Instant::now() + Duration::from_secs(a.wait_secs);
            let probe = client(Duration::from_secs(2))?;
            loop {
                if probe.get(format!("{base}/plinth/v1/status")).send().await.is_err() {
                    waited_ms = Some(t.elapsed().as_millis() as u64);
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(Box::new(out::CliError::new(
                        plinth_core::msg::Coded::new(plinth_core::msg::Code::StopFailed).with("detail", format!("the gateway at {base} still answers {} s after the stop request", a.wait_secs)),
                        format!("the gateway at {base} still answers {} s after the stop request", a.wait_secs),
                    )));
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
        if out::json() {
            out::print_json(json!({ "stopped": true, "mode": if a.model_only { "model_only" } else { "shutdown" }, "url": base, "waited_ms": waited_ms }))?;
        } else if a.model_only {
            println!("The model at {base} is stopped; the gateway keeps running.");
        } else {
            println!("The gateway at {base} is stopped ({:.1}s).", t.elapsed().as_secs_f64());
        }
        Ok(exit::OK)
    })
}

// ------------------------------------------------------------------------------------------------ for run / serve / gateway

/// Lets `plinth stop` end this process: the gateway's `POST /plinth/v1/shutdown` fires the returned notifier.
pub fn install_shutdown(gw: &Gateway) -> Arc<Notify> {
    let n = Arc::new(Notify::new());
    let hook = n.clone();
    gw.set_shutdown_hook(Some(Arc::new(move || hook.notify_one())));
    n
}

/// Waits until somebody asks to stop: Ctrl+C / Ctrl+Break / closing the console (`"signal"`) or `plinth stop` (`"api"`).
pub async fn wait_for_stop(n: &Notify) -> &'static str {
    tokio::select! {
        _ = crate::engines::stop_signal() => "signal",
        _ = n.notified() => "api",
    }
}

/// `http://127.0.0.1:<port>` for a listening address (an unspecified address is reached through loopback).
pub fn base_url(addr: SocketAddr) -> String {
    if addr.ip().is_unspecified() {
        format!("http://127.0.0.1:{}", addr.port())
    } else {
        format!("http://{addr}")
    }
}

/// True once something accepts connections on the gateway's address (it does as soon as `Gateway::start` returns;
/// this makes "ready" mean "answers" and not "was asked to listen").
pub async fn wait_listening(addr: SocketAddr) -> bool {
    let target = if addr.ip().is_unspecified() { SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), addr.port()) } else { addr };
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(target).await.is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::local_base;

    fn msg(e: Box<dyn std::error::Error>) -> String {
        e.to_string()
    }

    #[test]
    fn a_clean_origin_of_this_pc_is_accepted_and_normalised() {
        for (given, want) in [
            ("http://127.0.0.1:17870", "http://127.0.0.1:17870"),
            ("http://127.0.0.1:17870/", "http://127.0.0.1:17870"),
            ("HTTP://LocalHost:8080", "http://localhost:8080"),
            ("http://[::1]:9", "http://[::1]:9"),
            ("http://127.0.0.2:1", "http://127.0.0.2:1"),
            ("http://localhost", "http://localhost:80"),
            ("  http://127.0.0.1:5  ", "http://127.0.0.1:5"),
        ] {
            assert_eq!(local_base(given).unwrap(), want, "{given}");
        }
    }

    /// Each refusal names the wrong part and never repeats what was typed (it may hold a password or a token).
    #[test]
    fn everything_else_is_refused_without_echoing_the_input() {
        for (given, part) in [
            ("http://user:hunter2@127.0.0.1:17870", "user name or password"),
            ("http://hunter2@127.0.0.1:17870", "user name or password"),
            ("http://:hunter2@127.0.0.1:17870", "user name or password"),
            ("http://127.0.0.1:17870/secretpath", "path"),
            ("http://127.0.0.1:17870/v1/hunter2", "path"),
            ("http://127.0.0.1:17870?token=hunter2", "query"),
            ("http://127.0.0.1:17870/?", "query"),
            ("http://127.0.0.1:17870#hunter2", "fragment"),
            ("http://127.0.0.1:17870/#", "fragment"),
            ("https://127.0.0.1:17870", "scheme"),
            ("ftp://127.0.0.1:1", "scheme"),
            ("http://hunter2.example:17870", "host"),
            ("http://192.0.2.1:17870", "host"),
            ("http://localhost.hunter2.test:1", "host"),
            ("hunter2", "not an address"),
            ("", "not an address"),
            ("http://127.0.0.1:notaport-hunter2", "not an address"),
        ] {
            let m = msg(local_base(given).unwrap_err());
            assert!(m.contains(part), "{given:?}: {m}");
            assert!(!m.contains("hunter2") && !m.contains("secretpath") && !m.contains("192.0.2.1") && !m.contains("example"), "the input is repeated: {m}");
        }
    }
}
