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

/// The lines a person sees at `run`, `serve` or `gateway` when the loopback exemption is really in effect. They name what
/// a local program may then do, what does not change (other devices, the unsigned page's management sign-in), and when to
/// keep it on. The tests read this one copy, so the CLI, the status output and the documentation cannot drift apart silently.
pub const EXEMPTION_WARNING: [&str; 4] = [
    "Warning: the loopback exemption is on.",
    "A local program may switch or stop the running model without a key or an /admin sign-in (it does not change model files).",
    "Other devices still need the key; this is not the no-key LAN mode, and management actions on the /admin page still require a sign-in.",
    "Enable it only when you trust the local users and programs on this PC.",
];

/// True only where `loopback_exempt` changes an admission: remote (LAN) mode is on, it requires keys, and the switch is
/// set. With remote mode off the switch is not consulted (the gateway is loopback-only anyway); in the no-key LAN mode
/// private clients are already admitted without a key, so the exemption adds nothing and a warning would be a false alarm.
pub fn exemption_changes_admission(remote: bool, keys_required: bool, exempt: bool) -> bool {
    remote && keys_required && exempt
}

/// A one-line reminder for `plinth status` when the exemption is in effect (see [`exemption_changes_admission`]).
pub fn exemption_status_line(remote: bool, keys_required: bool, exempt: bool) -> Option<&'static str> {
    exemption_changes_admission(remote, keys_required, exempt)
        .then_some("the loopback exemption is ON: local programs may switch or stop the running model without a key or a sign-in (only on a PC whose users and programs you trust)")
}

/// Prints [`EXEMPTION_WARNING`] to stderr for a person. Text mode only: the `--json` result objects and their event
/// stream stay exactly as they were. Does nothing when the switch is off or cannot change an admission.
pub fn print_exemption_warning(remote: bool, keys_required: bool, exempt: bool) {
    if crate::out::json() || !exemption_changes_admission(remote, keys_required, exempt) {
        return;
    }
    for line in EXEMPTION_WARNING {
        eprintln!("{line}");
    }
}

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
    /// Let this PC skip the key when remote access is on and requires one.
    ///
    /// In that key mode the local exemption also changes the management API: a local program may switch or stop the
    /// running model without a key or an `/admin` sign-in (it does not change model files). Other devices still need the
    /// key; this is not the no-key LAN mode, and management actions on the `/admin` page still require a sign-in. Only
    /// pass this when you trust the local users and programs on this PC.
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

/// Prints the URLs other devices can use and the firewall state of `listen`'s port. Reads the firewall,
/// never changes it; on a platform whose firewall cannot be read (Linux) it says so and prints no
/// Windows command.
///
/// Every caller but `plinth net` runs while this CLI is the process listening on the port (`plinth run`,
/// `plinth serve`, `plinth models`), so the rule it reports on is scoped to this executable: a Windows
/// Firewall rule is per program, and a rule for the desktop app says nothing about the CLI.
pub fn print_remote_info(listen: SocketAddr) {
    let program = cli_program();
    print_remote_view(&remote_view(listen, program.as_deref()));
}

/// This CLI executable: the program that listens on the gateway port when the CLI serves it.
fn cli_program() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

/// What `plinth net`, the `ready` event and the remote summary report: the LAN addresses other devices
/// can use for the gateway port, and the firewall state of that port. Built in one place so the printed
/// summary and the JSON cannot disagree about the port, the addresses or the rule.
struct RemoteView {
    listen: SocketAddr,
    shown: Vec<net::LanAddress>,
    firewall: net::FirewallReport,
    /// False when this platform's address probe could not run: the list is empty because nothing read it,
    /// and the caller has already printed why, so "no address found" would be a second, wrong answer.
    addresses_read: bool,
}

fn remote_view(listen: SocketAddr, program: Option<&Path>) -> RemoteView {
    remote_view_from(listen, program, net::firewall_rules(listen.port()))
}

/// The same view over rules the caller already has: `net_cmd` and the summaries pass what Windows
/// reported, and the tests pass the rules they made up, so neither has to start PowerShell to ask
/// whether a rule opens the port. On a platform without Windows Firewall the rules are ignored and
/// the view says the firewall is unsupported there.
fn remote_view_from(listen: SocketAddr, program: Option<&Path>, rules: Option<Vec<net::FirewallRule>>) -> RemoteView {
    let all = net::lan_ipv4_addresses();
    let shown = shown_for(&all, listen);
    RemoteView { listen, shown, firewall: net::firewall_report_from(listen.port(), program, rules), addresses_read: true }
}

/// The addresses worth putting in front of a person: every recommended one for a wide listen address,
/// or the one address the person asked for.
fn shown_for(all: &[net::LanAddress], listen: SocketAddr) -> Vec<net::LanAddress> {
    if listen.ip().is_unspecified() {
        all.iter().filter(|a| a.recommended()).cloned().collect()
    } else {
        all.iter().filter(|a| IpAddr::V4(a.ip) == listen.ip()).cloned().collect()
    }
}

fn print_remote_view(v: &RemoteView) {
    let port = v.listen.port();
    if v.shown.is_empty() && v.addresses_read {
        println!("No LAN address found for {}.", v.listen.ip());
    }
    for a in &v.shown {
        println!("  other devices: http://{}:{port}/v1   ({})", a.ip, a.adapter);
    }
    match &v.firewall {
        net::FirewallReport::Windows(fw) => print_windows_firewall(port, fw),
        net::FirewallReport::Unsupported(u) => println!("Firewall ({}): {}", u.platform, u.detail),
    }
}

/// The Windows Firewall half, unchanged: the state the query read and the `netsh` command that adds the
/// rule. Only reached with a [`net::FirewallStatus`], which only Windows produces.
fn print_windows_firewall(port: u16, fw: &net::FirewallStatus) {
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

/// The program `plinth net` scopes its rule to — the one read-only diagnostic, and the command issue #201
/// is about. In order: the path the user gave (`--program`), a sibling `plinth-desktop.exe` when this CLI
/// has one (the desktop app is the usual listener of the gateway port), and otherwise no program at all —
/// a port-only rule, still `profile=private` and `remoteip=localsubnet`.
///
/// Only this command prefers the desktop binary. [`print_remote_info`] and [`remote_info`] name this
/// executable, because `plinth run`, `serve` and `models` are themselves the process listening there, and
/// a rule scoped to another program does not open their port. Whichever path comes out is used both for
/// the `netsh` command and for matching the rules Windows already has.
fn net_program(explicit: Option<&Path>, cli_exe: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.to_path_buf());
    }
    let sibling = cli_exe?.parent()?.join(DESKTOP_BINARY);
    sibling.is_file().then_some(sibling)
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
/// part of the `ready` event), for the program this CLI is: see [`print_remote_info`].
pub fn remote_info(listen: SocketAddr) -> serde_json::Value {
    remote_info_from(listen, net::firewall_rules(listen.port()))
}

fn remote_info_from(listen: SocketAddr, rules: Option<Vec<net::FirewallRule>>) -> serde_json::Value {
    let program = cli_program();
    remote_json(&remote_view_from(listen, program.as_deref(), rules))
}

fn remote_json(v: &RemoteView) -> serde_json::Value {
    serde_json::json!({
        "enabled": true,
        "urls": net::base_urls(&v.shown, v.listen.port()),
        "firewall": v.firewall,
    })
}

/// `plinth net`: LAN addresses and the firewall state of the gateway port (Windows Firewall on Windows;
/// on Linux, what this platform can honestly read, plus DNS and a real TCP/HTTP check of the port).
pub fn net_cmd(args: NetArgs) -> Res<u8> {
    let port = crate::defaults::port(args.port);
    let program = net_program(args.program.as_deref(), cli_program().as_deref());
    let listen = SocketAddr::new(IpAddr::from([0, 0, 0, 0]), port);
    let report = net::net_report(port, program.as_deref());
    if crate::out::json() {
        crate::out::print_json(serde_json::to_value(&report)?)?;
        return Ok(0);
    }
    println!("LAN addresses of this PC:");
    #[cfg(not(windows))]
    if let Some(p) = &report.addresses_probe {
        if !p.ok {
            println!("  could not be read: {}", p.detail.as_deref().unwrap_or("the address probe failed"));
        }
    }
    // On Windows this is the list `plinth net` has always printed; the address probe only adds a line on
    // platforms whose list can be empty because a tool is missing.
    for a in &report.addresses {
        let (ip, adapter) = (&a.ip, &a.adapter);
        println!("  {ip:<16} {adapter}{}{}", if a.default_route { "  (default route)" } else { "" }, if a.recommended() { "" } else { "  (virtual or link-local)" });
    }
    #[cfg(not(windows))]
    {
        if let Some(d) = &report.dns {
            println!("DNS: {}", dns_line(d));
        }
        if let Some(g) = &report.gateway {
            print_gateway(g);
        }
    }
    let addresses_read = report.addresses_probe.as_ref().is_none_or(|p| p.ok);
    let view = RemoteView { listen, shown: shown_for(&report.addresses, listen), firewall: report.firewall.clone(), addresses_read };
    print_remote_view(&view);
    Ok(0)
}

/// The DNS answer in one line: the resolvers and where they were read, or why they could not be.
#[cfg(not(windows))]
fn dns_line(d: &net::DnsReport) -> String {
    if d.ok {
        format!("{} (from {})", d.nameservers.join(", "), d.source)
    } else {
        format!("could not be read: {}", d.detail.as_deref().unwrap_or("no DNS source answered"))
    }
}

/// What the real TCP/HTTP check found, in one line: the gateway answering, or nothing there.
#[cfg(not(windows))]
fn print_gateway(g: &net::GatewayProbe) {
    if g.tcp {
        match g.http_status {
            Some(status) => println!("Gateway {}: TCP open, HTTP {status}.", g.address),
            None => println!("Gateway {}: TCP open, no HTTP answer: {}.", g.address, g.detail.as_deref().unwrap_or("no answer")),
        }
    } else {
        println!("Gateway {}: no TCP connection: {}.", g.address, g.detail.as_deref().unwrap_or("nothing answers"));
    }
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

    #[test]
    fn the_exemption_warning_is_quiet_unless_the_switch_changes_an_admission() {
        // not enabled, remote off, and no-key LAN: no warning of any kind
        assert!(!exemption_changes_admission(false, true, true), "remote mode off: the exemption is not consulted");
        assert!(!exemption_changes_admission(true, false, true), "no-key LAN: private clients already need no key");
        assert!(!exemption_changes_admission(true, true, false), "the default: no exemption");
        assert!(exemption_changes_admission(true, true, true), "key mode with the exemption: warning");
        for (remote, keys, exempt) in [(false, true, true), (true, false, true), (true, true, false)] {
            assert_eq!(exemption_status_line(remote, keys, exempt), None, "{remote} {keys} {exempt}");
        }
        let line = exemption_status_line(true, true, true).expect("the exemption is in effect");
        assert!(
            line.contains("local programs") && line.contains("switch or stop the running model") && line.contains("without a key or a sign-in"),
            "{line}"
        );
    }

    /// The person-visible hint itself, in its own process: the full copy on stderr only when the switch changes an admission, and
    /// nothing at all under `--json` (the machine-readable event stream stays as it was).
    #[test]
    fn the_startup_hint_is_printed_only_when_the_exemption_changes_an_admission() {
        const CHILD: &str = "PLINTH_TEST_CLI_WARNING_CHILD";
        if let Some(case) = std::env::var_os(CHILD) {
            let case = case.to_string_lossy().into_owned();
            let (remote, keys, exempt) = match case.as_str() {
                "exempt" | "exempt_json" => (true, true, true),
                "key" => (true, true, false),
                "no_key_lan" => (true, false, true),
                "local" => (false, true, true),
                other => panic!("unknown child case {other}"),
            };
            if case == "exempt_json" {
                crate::out::set_json(true);
            }
            print_exemption_warning(remote, keys, exempt);
            return;
        }
        for case in ["exempt", "key", "no_key_lan", "local", "exempt_json"] {
            let o = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("remote::tests::the_startup_hint_is_printed_only_when_the_exemption_changes_an_admission")
                .arg("--exact")
                .arg("--test-threads=1")
                // libtest captures a test's stderr unless this is given; the warning is the thing under test
                .arg("--nocapture")
                .env(CHILD, case)
                .output()
                .unwrap();
            assert!(o.status.success(), "{case}: {}", String::from_utf8_lossy(&o.stderr));
            let stderr = String::from_utf8_lossy(&o.stderr);
            if case == "exempt" {
                for line in EXEMPTION_WARNING {
                    assert!(stderr.contains(line), "{case}: missing {line:?} in {stderr}");
                }
            } else {
                assert!(!stderr.contains("Warning: the loopback exemption is on."), "{case} must not warn: {stderr}");
            }
        }
    }

    #[test]
    fn the_exemption_warning_names_what_local_programs_may_do_and_what_does_not_change() {
        let text = EXEMPTION_WARNING.join(" ");
        for needle in [
            "loopback exemption",
            "local program",
            "switch or stop the running model",
            "without a key",
            "/admin sign-in",
            "does not change model files",
            "Other devices still need the key",
            "not the no-key LAN mode",
            "require a sign-in",
            "trust the local users and programs",
        ] {
            assert!(text.contains(needle), "{needle:?} missing from: {text}");
        }
        assert!(!text.contains("all requests"), "the warning must not claim every request may write: {text}");
        assert!(!text.contains("change models"), "the warning must not say \"change models\" (it reads as editing model files): {text}");
    }

    #[test]
    fn generated_keys_survive_a_stale_desktop_save() {
        const CHILD: &str = "PLINTH_TEST_CLI_GENERATE_CHILD";
        if let Some(path) = std::env::var_os(CHILD) {
            let args = RemoteArgs {
                settings: Some(path.into()),
                generate_key: true,
                management_remote: true,
                ..Default::default()
            };
            let sec = resolve(&args, "127.0.0.1:0".parse().unwrap()).unwrap();
            assert!(sec.access_key.is_some() && sec.management_key.is_some());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let desktop = SettingsStore::at(&path);
        let mut stale = desktop.load().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("remote::tests::generated_keys_survive_a_stale_desktop_save").arg("--exact")
            .env(CHILD, &path).status().unwrap();
        assert!(status.success());
        let saved = std::fs::read(&path).unwrap();
        stale.language = "en".into();
        assert!(desktop.save(&stale).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        let restarted = SettingsStore::at(&path).load().unwrap();
        assert!(restarted.remote.access_key.is_some() && restarted.remote.management_key.is_some());
    }


    fn rule_for(program: &Path, port: u16) -> net::FirewallRule {
        net::FirewallRule {
            name: net::rule_name(port),
            profile: "Private".into(),
            program: program.display().to_string(),
            local_port: port.to_string(),
        }
    }

    /// Windows Firewall is per program (issue #201 review): a rule scoped to another executable does not
    /// open this one's port. The rules are a Windows concept, so the test runs where they exist.
    #[cfg(windows)]
    #[test]
    fn the_cli_summary_matches_a_rule_for_the_cli_and_not_a_desktop_one() {
        // `plinth run`, `serve` and `models` print this while the CLI itself listens on the port, so only a
        // rule scoped to this executable opens it.
        let cli = cli_program().expect("the test binary has a path");
        let desktop = Path::new(r"D:\Plinth\plinth-desktop.exe");
        let listen = SocketAddr::new(IpAddr::from([0, 0, 0, 0]), 17870);

        let v = remote_info_from(listen, Some(vec![rule_for(cli.as_path(), 17870)]));
        assert_eq!(v["firewall"]["rule_exists"], serde_json::json!(true), "{v}");
        assert!(
            v["firewall"]["add_rule"]["command_line"].as_str().is_some_and(|c| c.contains(&format!("program=\"{}\"", cli.display()))),
            "the command names the same program as the match: {v}"
        );

        let v = remote_info_from(listen, Some(vec![rule_for(desktop, 17870)]));
        assert_eq!(v["firewall"]["rule_exists"], serde_json::json!(false), "a desktop rule does not open the CLI's port: {v}");
        assert!(v["firewall"]["matching_rules"].as_array().is_some_and(|m| m.is_empty()), "{v}");

        // the printed summary reads the same view, so it cannot say anything else
        let view = remote_view_from(listen, Some(cli.as_path()), Some(vec![rule_for(desktop, 17870)]));
        let net::FirewallReport::Windows(fw) = &view.firewall else { panic!("a Windows rule set on Windows") };
        assert!(!fw.rule_exists);
    }

    /// No platform other than Windows may hand a person a `netsh`/PowerShell command: the remote summary
    /// and `plinth net` say the firewall is unsupported there instead.
    #[cfg(not(windows))]
    #[test]
    fn this_platform_never_offers_a_netsh_command() {
        let cli = cli_program().expect("the test binary has a path");
        let listen = SocketAddr::new(IpAddr::from([0, 0, 0, 0]), 17870);
        // even when a caller passes Windows rules, the report cannot claim them here
        let v = remote_info_from(listen, Some(vec![rule_for(cli.as_path(), 17870)]));
        let text = v.to_string();
        for forbidden in ["netsh", "Get-Net", "PowerShell", "HKEY"] {
            assert!(!text.contains(forbidden), "{forbidden} must not reach a Linux user: {text}");
        }
        assert_eq!(v["firewall"]["code"], serde_json::json!("unsupported_on_this_platform"));
        assert_eq!(v["firewall"]["checked"], serde_json::json!(false));
        assert_eq!(v["firewall"]["rule_exists"], serde_json::json!(false));
        assert_eq!(v["firewall"]["port"], serde_json::json!(17870));
    }

    #[test]
    fn net_cmd_prefers_a_desktop_sibling_next_to_this_executable() {
        // `plinth net` is the read-only diagnostic and the command issue #201 is about: the desktop app it
        // ships beside is the default, and `--program` names the CLI again for a `plinth gateway` user.
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("plinth.exe");
        std::fs::write(&cli, b"").unwrap();
        assert_eq!(net_program(None, Some(&cli)), None, "no desktop binary beside it: a port-only rule");
        let desktop = dir.path().join(DESKTOP_BINARY);
        std::fs::write(&desktop, b"").unwrap();
        let chosen = net_program(None, Some(&cli)).expect("the sibling is there");
        assert_eq!(chosen, desktop);
        assert_eq!(net_program(Some(&cli), Some(&cli)), Some(cli.clone()), "--program wins");
        assert_eq!(net_program(None, None), None, "no executable to look beside");
        // and the rule it builds is scoped to that resolved path, quoted in the pasted line
        let c = net::firewall_add_rule_command(17870, net::FirewallProfile::Private, Some(chosen.as_path()));
        assert!(c.command_line.ends_with(&format!("program=\"{}\"", chosen.display())), "{}", c.command_line);
    }

    #[test]
    fn without_a_program_the_rule_is_port_only_and_still_private() {
        let c = net::firewall_add_rule_command(17870, net::FirewallProfile::Private, None);
        assert!(!c.command_line.contains("program="), "{}", c.command_line);
        assert!(c.command_line.contains("profile=private remoteip=localsubnet"), "{}", c.command_line);
    }

    #[test]
    fn a_resolved_path_with_spaces_is_quoted_in_the_command_line() {
        let c = net::firewall_add_rule_command(17870, net::FirewallProfile::Private, Some(Path::new(r"C:\Program Files\Plinth\plinth-desktop.exe")));
        assert!(c.command_line.ends_with(r#"program="C:\Program Files\Plinth\plinth-desktop.exe""#), "{}", c.command_line);
        assert!(c.args.contains(&r"program=C:\Program Files\Plinth\plinth-desktop.exe".to_string()), "one value per argument: {:?}", c.args);
    }
}
