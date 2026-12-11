//! Remote gateway options shared by `plinth run` and `plinth gateway`, and `plinth net`.
//!
//! Listening on anything but this PC's loopback address needs an access key. The key comes from
//! `--access-key` / `PLINTH_ACCESS_KEY`, or from the settings file (`remote.access_key`), where
//! `--generate-key` stores a fresh one. The CLI never prints a key unless `--show-key` is given.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use clap::Args;
use plinth_engines::gateway::SecurityConfig;
use plinth_engines::net;
use plinth_runtime::settings::generate_access_key;
use plinth_runtime::{Settings, SettingsStore};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Args, Clone, Default)]
pub struct RemoteArgs {
    /// Access key for the inference API (`Authorization: Bearer <key>` or `x-api-key`). Also read
    /// from PLINTH_ACCESS_KEY. Used for this run only; it is not written anywhere.
    #[arg(long, env = "PLINTH_ACCESS_KEY", hide_env_values = true)]
    pub access_key: Option<String>,
    /// Settings file that holds `remote.access_key` and the other remote options (default:
    /// the settings.json the desktop app uses). Also PLINTH_SETTINGS.
    #[arg(long, env = "PLINTH_SETTINGS")]
    pub settings: Option<PathBuf>,
    /// Create an access key (32 random bytes, base64url) when the settings file has none, and store
    /// it there. The key is not printed; use --show-key to see it.
    #[arg(long)]
    pub generate_key: bool,
    /// Print the access key (and the management key, when there is one) on standard output.
    #[arg(long)]
    pub show_key: bool,
    /// Require the key even on a loopback listen address (remote mode without opening the network).
    #[arg(long)]
    pub require_key: bool,
    /// Requests from this PC need no key even in remote mode.
    #[arg(long)]
    pub loopback_exempt: bool,
    /// Let other devices use the management API (`/plinth/v1/...`: load, switch, stop models).
    /// It then needs its own key (--management-key, or one generated into the settings file).
    #[arg(long)]
    pub management_remote: bool,
    /// Key for the management API. Also PLINTH_MANAGEMENT_KEY. Used for this run only.
    #[arg(long, env = "PLINTH_MANAGEMENT_KEY", hide_env_values = true)]
    pub management_key: Option<String>,
    /// Largest request body in MiB (default 16 in remote mode).
    #[arg(long)]
    pub max_body_mib: Option<u32>,
}

/// Works out the gateway's security from the flags and the settings file. A loopback listen
/// address with no key flag gives the plain local gateway; anything else is remote mode and fails
/// without a key.
pub fn resolve(args: &RemoteArgs, listen: SocketAddr) -> Res<SecurityConfig> {
    let remote = !listen.ip().is_loopback()
        || args.access_key.is_some()
        || args.generate_key
        || args.require_key
        || args.management_remote;
    if !remote {
        return Ok(SecurityConfig::default());
    }
    let store = match &args.settings {
        Some(p) => SettingsStore::at(p),
        None => SettingsStore::default_location()?,
    };
    let loaded = store.load()?;
    let mut eff: Settings = loaded.clone();
    let mut to_save = loaded;
    let mut dirty = false;

    let r = &mut eff.remote;
    r.enabled = true;
    if let Some(k) = &args.access_key {
        r.access_key = Some(k.trim().to_string());
    }
    if let Some(k) = &args.management_key {
        r.management_key = Some(k.trim().to_string());
    }
    r.loopback_exempt |= args.loopback_exempt;
    r.management_remote |= args.management_remote;
    if let Some(m) = args.max_body_mib {
        r.max_body_mib = m;
    }
    if r.access_key.is_none() && args.generate_key {
        let k = generate_access_key()?;
        r.access_key = Some(k.clone());
        to_save.remote.access_key = Some(k);
        dirty = true;
    }
    if r.management_remote && r.management_key.is_none() {
        let k = generate_access_key()?;
        r.management_key = Some(k.clone());
        to_save.remote.management_key = Some(k);
        dirty = true;
    }
    // 0.1.7: a LAN listen address needs no key unless one is asked for (`--require-key`, an explicit key, or the
    // settings file's "keys required"). Without one the gateway is in the deliberate no-key LAN mode.
    let keys_required = args.require_key || args.access_key.is_some() || args.generate_key || args.management_remote || eff.lan.require_key;
    if keys_required && r.access_key.is_none() {
        return Err(format!(
            "{} is a LAN address with keys required, and no access key was given. Pass --access-key KEY (or set PLINTH_ACCESS_KEY), or add --generate-key to create one and store it in {}.",
            listen,
            store.path().display()
        )
        .into());
    }
    for (name, k) in [("access key", &r.access_key), ("management key", &r.management_key)] {
        if let Some(k) = k {
            if k.len() < 16 || k.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(format!("the {name} must be at least 16 characters without spaces").into());
            }
        }
    }
    if dirty {
        store.save(&to_save)?;
        crate::out::note(format!("Stored the new key(s) in {} (not printed; read them with --show-key).", store.path().display()));
    }
    if args.show_key {
        if crate::out::json() {
            crate::out::event("keys", serde_json::json!({ "access_key": eff.remote.access_key, "management_key": eff.remote.management_key }));
        } else {
            if let Some(k) = &eff.remote.access_key {
                println!("Access key: {k}");
            }
            if let Some(k) = &eff.remote.management_key {
                println!("Management key: {k}");
            }
        }
    }
    eff.lan.enabled = true;
    eff.lan.require_key = keys_required;
    let mut sec = SecurityConfig::from_settings(&eff)?;
    // a key given only for this run must not be taken for a stored one
    sec.remote = true;
    Ok(sec)
}

/// Prints the URLs other devices can use and the Windows Firewall state for `listen`'s port.
/// Reads the firewall, never changes it.
pub fn print_remote_info(listen: SocketAddr) {
    let program = firewall_program(None);
    print_remote_view(&remote_view(listen, program.as_deref()));
}

/// What `plinth net`, the `ready` event and the remote summary report: the LAN addresses other devices
/// can use for the gateway port, and the firewall state of that port. Built in one place so the printed
/// summary and the JSON cannot disagree about the port, the addresses or the rule.
struct RemoteView {
    listen: SocketAddr,
    shown: Vec<net::LanAddress>,
    firewall: net::FirewallStatus,
}

fn remote_view(listen: SocketAddr, program: Option<&Path>) -> RemoteView {
    let all = net::lan_ipv4_addresses();
    let shown: Vec<_> = if listen.ip().is_unspecified() {
        all.iter().filter(|a| a.recommended()).cloned().collect()
    } else {
        all.iter().filter(|a| IpAddr::V4(a.ip) == listen.ip()).cloned().collect()
    };
    RemoteView { listen, shown, firewall: net::check_firewall(listen.port(), program) }
}

fn print_remote_view(v: &RemoteView) {
    let port = v.listen.port();
    if v.shown.is_empty() {
        println!("No LAN address found for {}.", v.listen.ip());
    }
    for a in &v.shown {
        println!("  other devices: http://{}:{port}/v1   ({})", a.ip, a.adapter);
    }
    let fw = &v.firewall;
    if !fw.checked {
        println!("Windows Firewall: could not be read. If other devices cannot connect, run this as administrator:");
        println!("  {}", fw.add_rule.command_line);
    } else if fw.rule_exists {
        println!("Windows Firewall: an inbound rule already allows TCP {port} ({}).", rule_names(&fw.matching_rules));
    } else {
        println!("Windows Firewall: no inbound rule allows TCP {port}. Plinth does not change the firewall. To allow your local network, run this as administrator:");
        println!("  {}", fw.add_rule.command_line);
        println!("  remove it again: {}", fw.remove_rule.command_line);
    }
}

/// The desktop shell's executable, which ships next to the CLI in an installed Plinth.
const DESKTOP_BINARY: &str = "plinth-desktop.exe";

/// The program a firewall rule is scoped to.
///
/// The process listening on the gateway port is not always this one (issue #201): the desktop app,
/// `plinth-desktop.exe`, is the usual listener, and `plinth serve` / `plinth gateway` are the CLI itself.
/// So the rule names, in order: the path the user gave (`--program`), a sibling `plinth-desktop.exe` when
/// the CLI has one, and otherwise no program at all — a port-only rule, still `profile=private` and
/// `remoteip=localsubnet`, which lets the local network in without tying the rule to a binary that a
/// reinstall can move.
///
/// The same path is used for the `netsh` command and for matching the rules Windows already has, so an
/// existing desktop rule is reported as open instead of being handed a second one.
pub fn firewall_program(explicit: Option<&Path>) -> Option<PathBuf> {
    let cli = std::env::current_exe().ok();
    resolve_firewall_program(explicit, cli.as_deref(), |p| p.is_file())
}

fn resolve_firewall_program(explicit: Option<&Path>, cli_exe: Option<&Path>, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.to_path_buf());
    }
    let sibling = cli_exe?.parent()?.join(DESKTOP_BINARY);
    exists(&sibling).then_some(sibling)
}

#[derive(Args)]
pub struct NetArgs {
    /// Gateway port to check. Default: the port saved by the Plinth app (17870 unless changed there).
    #[arg(long)]
    pub port: Option<u16>,
    /// Program the firewall rule allows. Default: a `plinth-desktop.exe` next to this executable when
    /// there is one, otherwise a rule with no program (any program may use the port). Pass the path to
    /// `plinth.exe` when `plinth gateway` is the one serving the port.
    #[arg(long)]
    pub program: Option<PathBuf>,
}

/// What other devices can use to reach `listen`, and the firewall state of its port, as JSON (the `remote`
/// part of the `ready` event).
pub fn remote_info(listen: SocketAddr) -> serde_json::Value {
    let program = firewall_program(None);
    remote_json(&remote_view(listen, program.as_deref()))
}

fn remote_json(v: &RemoteView) -> serde_json::Value {
    serde_json::json!({
        "enabled": true,
        "urls": net::base_urls(&v.shown, v.listen.port()),
        "firewall": v.firewall,
    })
}

/// `plinth net`: LAN addresses and the firewall rule for the gateway port.
pub fn net_cmd(args: NetArgs) -> Res<u8> {
    let port = crate::defaults::port(args.port);
    let program = firewall_program(args.program.as_deref());
    let listen = SocketAddr::new(IpAddr::from([0, 0, 0, 0]), port);
    let view = remote_view(listen, program.as_deref());
    if crate::out::json() {
        let v = serde_json::json!({
            "addresses": net::lan_ipv4_addresses(),
            "urls": net::base_urls(&view.shown, port),
            "firewall": view.firewall,
        });
        crate::out::print_json(v)?;
        return Ok(0);
    }
    println!("LAN addresses of this PC:");
    for a in net::lan_ipv4_addresses() {
        println!("  {:<16} {}{}{}", a.ip, a.adapter, if a.default_route { "  (default route)" } else { "" }, if a.recommended() { "" } else { "  (virtual or link-local)" });
    }
    print_remote_view(&view);
    Ok(0)
}

/// At most three rule names, then "and N more".
fn rule_names(rules: &[net::FirewallRule]) -> String {
    let mut s = rules.iter().take(3).map(|r| r.name.as_str()).collect::<Vec<_>>().join(", ");
    if rules.len() > 3 {
        s.push_str(&format!(" and {} more", rules.len() - 3));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exists_only(known: &'static str) -> impl Fn(&Path) -> bool {
        move |p: &Path| p == Path::new(known)
    }

    #[test]
    fn a_desktop_sibling_next_to_the_cli_is_the_program_of_the_rule() {
        // issue #201: `D:\Plinth\plinth.exe` was named in the rule, while the desktop app listens on the port
        let cli = Path::new(r"D:\Plinth\plinth.exe");
        let chosen = resolve_firewall_program(None, Some(cli), exists_only(r"D:\Plinth\plinth-desktop.exe"));
        assert_eq!(chosen.as_deref(), Some(Path::new(r"D:\Plinth\plinth-desktop.exe")));
    }

    #[test]
    fn without_a_desktop_sibling_the_rule_names_no_program() {
        assert_eq!(resolve_firewall_program(None, Some(Path::new(r"D:\Plinth\plinth.exe")), |_: &Path| false), None);
        assert_eq!(resolve_firewall_program(None, None, |_: &Path| true), None, "no executable to look beside");
        // what that leaves is a port-only rule, still private and limited to the local subnet
        let c = net::firewall_add_rule_command(17870, net::FirewallProfile::Private, None);
        assert!(!c.command_line.contains("program="), "{}", c.command_line);
        assert!(c.command_line.contains("profile=private remoteip=localsubnet"), "{}", c.command_line);
    }

    #[test]
    fn the_program_flag_wins_over_a_desktop_sibling() {
        let cli = Path::new(r"D:\Plinth\plinth.exe");
        let chosen = resolve_firewall_program(Some(cli), Some(cli), exists_only(r"D:\Plinth\plinth-desktop.exe"));
        assert_eq!(chosen.as_deref(), Some(Path::new(r"D:\Plinth\plinth.exe")), "a `plinth gateway` user can name the CLI");
    }

    #[test]
    fn a_resolved_path_with_spaces_is_quoted_in_the_command_line() {
        let cli = Path::new(r"C:\Program Files\Plinth\plinth.exe");
        let chosen = resolve_firewall_program(None, Some(cli), exists_only(r"C:\Program Files\Plinth\plinth-desktop.exe")).unwrap();
        let c = net::firewall_add_rule_command(17870, net::FirewallProfile::Private, Some(chosen.as_path()));
        assert!(c.command_line.ends_with(r#"program="C:\Program Files\Plinth\plinth-desktop.exe""#), "{}", c.command_line);
        assert!(c.args.contains(&r"program=C:\Program Files\Plinth\plinth-desktop.exe".to_string()), "one value per argument: {:?}", c.args);
    }

    #[test]
    fn an_existing_desktop_rule_is_reported_as_open() {
        let desktop = Path::new(r"D:\Plinth\plinth-desktop.exe");
        let rules = vec![net::FirewallRule {
            name: "Plinth gateway".into(),
            profile: "Private".into(),
            program: desktop.display().to_string(),
            local_port: "17870".into(),
        }];
        assert_eq!(net::rules_open_port(&rules, 17870, Some(desktop)).len(), 1, "the desktop rule the user already has now matches");
        assert!(net::rules_open_port(&rules, 17870, Some(Path::new(r"D:\Plinth\plinth.exe"))).is_empty(), "the CLI's own path never matched it");
    }
}
