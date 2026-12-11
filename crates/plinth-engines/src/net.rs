//! What the desktop shows next to the remote switch: this PC's LAN addresses, and whether Windows
//! Firewall lets the gateway port in.
//!
//! Nothing here changes the firewall. [`check_firewall`] only reads it, and
//! [`firewall_add_rule_command`] only *builds* the `netsh` command; the desktop runs it elevated
//! after the user confirms.

use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// One IPv4 address of this PC that another device could use.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LanAddress {
    pub ip: Ipv4Addr,
    /// The adapter's name in Windows (`Ethernet`, `WLAN`).
    pub adapter: String,
    /// The adapter's driver description.
    pub description: String,
    /// The adapter has a default gateway: it is the one that reaches the router.
    pub default_route: bool,
    /// Hyper-V, WSL, VMware, VirtualBox, Docker, Bluetooth and similar: other devices rarely reach these.
    pub likely_virtual: bool,
    /// 169.254.x.x: no address was assigned.
    pub link_local: bool,
}

impl LanAddress {
    /// The addresses worth showing first: real adapters with an address.
    pub fn recommended(&self) -> bool {
        !self.likely_virtual && !self.link_local
    }
}

pub fn looks_virtual(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["vethernet", "hyper-v", "vmware", "virtualbox", "vbox", "wsl", "docker", "bluetooth", "loopback", "pseudo", "tap-windows", "vpn", "virtual", "mihomo", "clash", "wintun"].iter().any(|k| n.contains(k))
}

/// Up, non-loopback IPv4 addresses, the ones on a real adapter with a default gateway first.
pub fn lan_ipv4_addresses() -> Vec<LanAddress> {
    let mut v = platform::adapters();
    v.sort_by_key(|a| (!a.recommended(), !a.default_route, a.ip));
    v
}

/// Gateway URLs for the addresses: `http://192.168.1.20:17870/v1`.
pub fn base_urls(addrs: &[LanAddress], port: u16) -> Vec<String> {
    addrs.iter().map(|a| format!("http://{}:{port}/v1", a.ip)).collect()
}

/// True when `ip` is an address of one of this PC's adapters (or loopback / unspecified), so that a
/// listen address typed by the user can be checked before binding.
pub fn is_local_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_unspecified() || platform::adapters().iter().any(|a| a.ip == v4),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified(),
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    const IF_TYPE_LOOPBACK: u32 = 24;
    const IF_TYPE_TUNNEL: u32 = 131;
    const OPER_UP: i32 = 1;

    unsafe fn wstr(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }

    pub fn adapters() -> Vec<LanAddress> {
        let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size = 16 * 1024u32;
        let mut buf: Vec<u64> = Vec::new();
        // SAFETY: the buffer is 8-byte aligned and sized by the API (retry on ERROR_BUFFER_OVERFLOW = 111);
        // the linked list it fills lives inside the buffer, which outlives every pointer read below.
        unsafe {
            for _ in 0..4 {
                buf = vec![0u64; (size as usize).div_ceil(8)];
                let r = GetAdaptersAddresses(AF_INET as u32, flags, std::ptr::null(), buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH, &mut size);
                if r == 0 {
                    break;
                }
                if r != 111 {
                    return Vec::new();
                }
            }
            let mut out = Vec::new();
            let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
            while !a.is_null() {
                let ad = &*a;
                if ad.OperStatus == OPER_UP && ad.IfType != IF_TYPE_LOOPBACK && ad.IfType != IF_TYPE_TUNNEL {
                    let (adapter, description) = (wstr(ad.FriendlyName), wstr(ad.Description));
                    let virt = looks_virtual(&adapter) || looks_virtual(&description);
                    let mut u = ad.FirstUnicastAddress;
                    while !u.is_null() {
                        let ua = &*u;
                        let sa = ua.Address.lpSockaddr;
                        if !sa.is_null() && (*sa).sa_family == AF_INET {
                            let sin = &*(sa as *const SOCKADDR_IN);
                            let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.S_un.S_addr));
                            if !ip.is_loopback() && !ip.is_unspecified() {
                                out.push(LanAddress {
                                    ip,
                                    adapter: adapter.clone(),
                                    description: description.clone(),
                                    default_route: !ad.FirstGatewayAddress.is_null(),
                                    likely_virtual: virt,
                                    link_local: ip.is_link_local(),
                                });
                            }
                        }
                        u = ua.Next;
                    }
                }
                a = ad.Next;
            }
            out
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    /// Linux: the IPv4 addresses of `/proc/net/fib_trie` are the routing table's view of this host, not its
    /// interfaces. The interface list comes from `ip -o addr` when `iproute2` is present (the usual case),
    /// parsed with the same shape the Windows probe returns; without it there is no answer for P0 rather
    /// than a wrong one. Adapter/description carry the interface name; the default-route flag is answered
    /// from `/proc/net/route` (the interface of the `00000000` destination).
    pub fn adapters() -> Vec<LanAddress> {
        let out = std::process::Command::new("ip")
            .args(["-o", "addr", "show", "scope", "global"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        let Ok(out) = out else { return Vec::new() };
        if !out.status.success() { return Vec::new(); }
        let text = String::from_utf8_lossy(&out.stdout);
        let default_iface = default_route_iface();
        let mut v = Vec::new();
        for line in text.lines() {
            // `2: eth0    inet 192.168.1.20/24 brd ... scope global ...`
            let mut fields = line.split_whitespace();
            let _idx = fields.next();
            let iface = fields.next().unwrap_or("").trim_end_matches(':');
            let kind = fields.next().unwrap_or("");
            let addr = fields.next().unwrap_or("");
            if kind != "inet" || iface == "lo" { continue; }
            let Some(ip_str) = addr.split('/').next() else { continue };
            let Ok(ip) = ip_str.parse::<Ipv4Addr>() else { continue };
            if ip.is_loopback() || ip.is_unspecified() { continue; }
            let virt = looks_virtual(iface);
            v.push(LanAddress {
                ip,
                adapter: iface.to_string(),
                description: iface.to_string(),
                default_route: default_iface.as_deref() == Some(iface),
                likely_virtual: virt,
                link_local: ip.is_link_local(),
            });
        }
        v
    }
    fn default_route_iface() -> Option<String> {
        let text = std::fs::read_to_string("/proc/net/route").ok()?;
        for line in text.lines().skip(1) {
            let mut f = line.split_whitespace();
            let iface = f.next()?;
            let dest = f.next()?;
            if dest == "00000000" {
                return Some(iface.to_string());
            }
        }
        None
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use super::*;
    pub fn adapters() -> Vec<LanAddress> {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------------------------
// Windows Firewall

/// Which network profiles the rule applies to. `Private` is a home or office LAN; a network that
/// Windows calls `Public` (cafe, hotel) is deliberately not opened by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirewallProfile {
    Private,
    PrivateAndDomain,
    All,
}

impl FirewallProfile {
    fn netsh(self) -> &'static str {
        match self {
            FirewallProfile::Private => "private",
            FirewallProfile::PrivateAndDomain => "private,domain",
            FirewallProfile::All => "any",
        }
    }
}

/// A command for the desktop to run elevated (ShellExecute `runas`, or an elevated process).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FirewallCommand {
    /// `netsh`
    pub program: String,
    /// Arguments as `netsh` sees them, one entry per argument (`name=Plinth gateway TCP 17870` is one).
    pub args: Vec<String>,
    /// The same as one line for display or `cmd`: values with spaces are quoted.
    pub command_line: String,
    pub rule_name: String,
    pub needs_elevation: bool,
}

pub fn rule_name(port: u16) -> String {
    format!("Plinth gateway TCP {port}")
}

/// Builds `netsh advfirewall firewall add rule ...` for an inbound TCP rule on `port`.
/// `remoteip=localsubnet` limits it to the local network; `program` (the executable allowed to listen,
/// when there is one) limits it to that program. Does not run anything.
///
/// Two forms, both correct for `netsh`: `args` has one value per argument and no quotes (the caller
/// passes them as a real argument vector), while `command_line` is the line a person pastes into `cmd`,
/// where every value with a space is quoted and `program` is always quoted — a path with a space is a
/// `netsh` syntax error unquoted (issue #201), and quoting every path keeps the pasted line working
/// wherever Plinth is installed.
pub fn firewall_add_rule_command(port: u16, profile: FirewallProfile, program: Option<&Path>) -> FirewallCommand {
    let name = rule_name(port);
    let mut kv: Vec<(&str, String)> = vec![
        ("name", name.clone()),
        ("dir", "in".into()),
        ("action", "allow".into()),
        ("protocol", "TCP".into()),
        ("localport", port.to_string()),
        ("profile", profile.netsh().into()),
        ("remoteip", "localsubnet".into()),
    ];
    if let Some(p) = program {
        kv.push(("program", p.display().to_string()));
    }
    let mut args: Vec<String> = ["advfirewall", "firewall", "add", "rule"].iter().map(|s| s.to_string()).collect();
    args.extend(kv.iter().map(|(k, v)| format!("{k}={v}")));
    let quote = |s: &str| if s.contains(' ') { format!("\"{s}\"") } else { s.to_string() };
    let mut line = String::from("netsh advfirewall firewall add rule");
    for (k, v) in &kv {
        let shown = if *k == "program" { format!("\"{v}\"") } else { quote(v) };
        line.push_str(&format!(" {k}={shown}"));
    }
    FirewallCommand { program: "netsh".into(), args, command_line: line, rule_name: name, needs_elevation: true }
}

/// The command that removes the rule again.
pub fn firewall_remove_rule_command(port: u16) -> FirewallCommand {
    let name = rule_name(port);
    FirewallCommand {
        program: "netsh".into(),
        args: ["advfirewall", "firewall", "delete", "rule"].iter().map(|s| s.to_string()).chain([format!("name={name}")]).collect(),
        command_line: format!("netsh advfirewall firewall delete rule name=\"{name}\""),
        rule_name: name,
        needs_elevation: true,
    }
}

/// One enabled inbound allow rule that opens the port.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FirewallRule {
    pub name: String,
    /// `Private`, `Public, Private`, `Any` ... as Windows reports it.
    pub profile: String,
    pub program: String,
    pub local_port: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FirewallStatus {
    pub port: u16,
    /// False when the firewall could not be read (not Windows, PowerShell blocked, timeout): the UI
    /// should say "could not check" and still offer the command.
    pub checked: bool,
    /// An enabled inbound allow rule already lets this TCP port in.
    pub rule_exists: bool,
    pub matching_rules: Vec<FirewallRule>,
    pub add_rule: FirewallCommand,
    pub remove_rule: FirewallCommand,
}

/// Does a Windows firewall port filter value (`80`, `8000-8100`, `Any`) cover `port`? `Any` is
/// reported separately by the caller because it also depends on the rule's program.
pub fn port_filter_matches(filter: &str, port: u16) -> bool {
    let f = filter.trim();
    if let Some((a, b)) = f.split_once('-') {
        if let (Ok(a), Ok(b)) = (a.trim().parse::<u16>(), b.trim().parse::<u16>()) {
            return (a..=b).contains(&port);
        }
        return false;
    }
    f.parse::<u16>().is_ok_and(|p| p == port)
}

/// Which of the rules the query returned let a connection from the local network reach `port` of
/// `our_program`: a rule for that port that covers any program or ours, or a rule for our program that
/// covers any port. A rule for every port of every program is not counted: Windows has no such rule
/// in a normal setup, and an app-specific rule that looks like one (store apps, services) would give
/// a wrong "already open".
pub fn rules_open_port(rules: &[FirewallRule], port: u16, our_program: Option<&Path>) -> Vec<FirewallRule> {
    let ours = our_program.map(|p| p.display().to_string().to_ascii_lowercase());
    rules
        .iter()
        .filter(|r| {
            let is_ours = ours.as_ref().is_some_and(|o| r.program.trim().to_ascii_lowercase() == *o);
            let any_program = r.program.trim().eq_ignore_ascii_case("any");
            let ports: Vec<&str> = r.local_port.split(',').collect();
            if ports.iter().any(|p| port_filter_matches(p, port)) {
                return any_program || is_ours;
            }
            ports.iter().any(|p| p.trim().eq_ignore_ascii_case("any")) && is_ours
        })
        .cloned()
        .collect()
}
// Read through the firewall's COM policy object: unlike Get-NetFirewall* (which answers "access denied"
// to a standard user) it can be read without administrator rights, takes about 0.1 s, and its property
// names do not depend on the Windows display language.
#[cfg(windows)]
const FIREWALL_SCRIPT: &str = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'
$pol = New-Object -ComObject HNetCfg.FwPolicy2
$names = @()
$out = foreach ($r in $pol.Rules) {
  # inbound, enabled, allow, TCP (6) or any protocol (256); not tied to a Windows service or a store app, not
  # limited to one local address or one kind of network interface (those rules do not open our port)
  if ($r.Direction -eq 1 -and $r.Enabled -and $r.Action -eq 1 -and ($r.Protocol -eq 6 -or $r.Protocol -eq 256) -and
      [string]::IsNullOrWhiteSpace([string]$r.ServiceName) -and [string]::IsNullOrWhiteSpace([string]$r.LocalAppPackageId) -and
      ([string]::IsNullOrWhiteSpace([string]$r.LocalAddresses) -or $r.LocalAddresses -eq '*') -and [string]$r.InterfaceTypes -eq 'All') {
    $pr = [int]$r.Profiles
    $profile = if ($pr -lt 0 -or $pr -ge 7) { 'Any' } else { (@(if ($pr -band 1) { 'Domain' }; if ($pr -band 2) { 'Private' }; if ($pr -band 4) { 'Public' }) -join ', ') }
    $lp = [string]$r.LocalPorts
    if ([string]::IsNullOrWhiteSpace($lp) -or $lp -eq '*') { $lp = 'Any' }
    $app = [string]$r.ApplicationName
    if ([string]::IsNullOrWhiteSpace($app)) { $app = 'Any' }
    [pscustomobject]@{ name = [string]$r.Name; profile = $profile; program = $app; local_port = $lp }
  }
}
ConvertTo-Json -Compress -InputObject @($out)
"#;

/// Reads the Windows Firewall (read only, a PowerShell call that takes a second or two; run it on a
/// blocking thread) and says whether an inbound allow rule opens `port`, plus the command that adds
/// one. `program` is the executable the port belongs to.
pub fn check_firewall(port: u16, program: Option<&Path>) -> FirewallStatus {
    firewall_status(port, program, firewall_rules(port))
}

/// The enabled inbound allow rules of the local Windows Firewall (`None`: could not be read). Split out of
/// [`check_firewall`] so a caller can hold the rules and ask about more than one program, and so a test can
/// ask without starting PowerShell.
pub fn firewall_rules(port: u16) -> Option<Vec<FirewallRule>> {
    query_firewall(port)
}

/// [`check_firewall`] over rules the caller already has (or has made up): the same commands and the same
/// matching decision, with no firewall read of its own.
pub fn firewall_status(port: u16, program: Option<&Path>, rules: Option<Vec<FirewallRule>>) -> FirewallStatus {
    let add = firewall_add_rule_command(port, FirewallProfile::Private, program);
    let remove = firewall_remove_rule_command(port);
    let (checked, matching) = match &rules {
        Some(r) => (true, rules_open_port(r, port, program)),
        None => (false, Vec::new()),
    };
    FirewallStatus { port, checked, rule_exists: !matching.is_empty(), matching_rules: matching, add_rule: add, remove_rule: remove }
}

#[cfg(windows)]
fn query_firewall(port: u16) -> Option<Vec<FirewallRule>> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let script = FIREWALL_SCRIPT.replace("__PORT__", &port.to_string());
    plinth_runtime::dialogs::no_system_error_dialogs();
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = std::io::Read::read_to_end(&mut stdout, &mut b);
        b
    });
    let t = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if t.elapsed() < Duration::from_secs(30) => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let bytes = reader.join().ok()?;
    if !status.success() {
        return None;
    }
    parse_rules_json(&String::from_utf8_lossy(&bytes))
}

#[cfg(not(windows))]
fn query_firewall(_port: u16) -> Option<Vec<FirewallRule>> {
    None
}

pub fn parse_rules_json(text: &str) -> Option<Vec<FirewallRule>> {
    let t = text.trim().trim_start_matches('\u{feff}');
    if t.is_empty() {
        return Some(Vec::new());
    }
    serde_json::from_str(t).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_rule_command_is_exact() {
        let c = firewall_add_rule_command(17870, FirewallProfile::Private, None);
        assert_eq!(
            c.command_line,
            "netsh advfirewall firewall add rule name=\"Plinth gateway TCP 17870\" dir=in action=allow protocol=TCP localport=17870 profile=private remoteip=localsubnet"
        );
        assert_eq!(c.program, "netsh");
        assert_eq!(&c.args[..4], ["advfirewall", "firewall", "add", "rule"]);
        assert!(c.args.contains(&"name=Plinth gateway TCP 17870".to_string()));
        assert!(c.needs_elevation);
        let p = firewall_add_rule_command(8080, FirewallProfile::PrivateAndDomain, Some(Path::new(r"C:\Program Files\Plinth\plinth.exe")));
        assert!(p.command_line.ends_with("profile=private,domain remoteip=localsubnet program=\"C:\\Program Files\\Plinth\\plinth.exe\""), "{}", p.command_line);
        assert_eq!(firewall_remove_rule_command(17870).command_line, "netsh advfirewall firewall delete rule name=\"Plinth gateway TCP 17870\"");
    }

    #[test]
    fn the_program_is_quoted_in_the_pasted_line_and_one_bare_value_in_argv() {
        // issue #201: a path without a space is quoted too, so the line works wherever Plinth is installed
        let c = firewall_add_rule_command(17870, FirewallProfile::Private, Some(Path::new(r"D:\Plinth\plinth-desktop.exe")));
        assert!(c.command_line.ends_with(r#"remoteip=localsubnet program="D:\Plinth\plinth-desktop.exe""#), "{}", c.command_line);
        assert!(c.args.contains(&r"program=D:\Plinth\plinth-desktop.exe".to_string()), "{:?}", c.args);
        assert!(!c.args.iter().any(|a| a.contains('"')), "argv carries one value per argument, no quotes: {:?}", c.args);
    }

    #[test]
    fn the_status_over_given_rules_names_one_program_for_the_rule_and_the_match() {
        let desktop = Path::new(r"D:\Plinth\plinth-desktop.exe");
        let rule = FirewallRule { name: rule_name(17870), profile: "Private".into(), program: desktop.display().to_string(), local_port: "17870".into() };
        let s = firewall_status(17870, Some(desktop), Some(vec![rule.clone()]));
        assert!(s.checked && s.rule_exists, "the desktop rule opens the port for the desktop program");
        assert!(s.add_rule.command_line.ends_with(&format!("program=\"{}\"", desktop.display())), "{}", s.add_rule.command_line);
        // the same rules read for another program: the port is not open for it, and the command says so
        let other = Path::new(r"D:\Plinth\plinth.exe");
        let s = firewall_status(17870, Some(other), Some(vec![rule]));
        assert!(s.checked && !s.rule_exists, "a rule is per program");
        assert!(s.matching_rules.is_empty());
        assert!(s.add_rule.command_line.ends_with(&format!("program=\"{}\"", other.display())), "{}", s.add_rule.command_line);
        // a firewall that could not be read: not checked, nothing claimed, the command still offered
        let s = firewall_status(17870, None, None);
        assert!(!s.checked && !s.rule_exists && s.matching_rules.is_empty());
        assert!(!s.add_rule.command_line.contains("program="), "{}", s.add_rule.command_line);
    }

    #[test]
    fn port_filters_and_program_scope() {
        assert!(port_filter_matches("17870", 17870));
        assert!(port_filter_matches("17000-18000", 17870));
        assert!(!port_filter_matches("80", 17870));
        assert!(!port_filter_matches("RPC", 17870));
        let rule = |n: &str, prog: &str, lp: &str| FirewallRule { name: n.into(), profile: "Private".into(), program: prog.into(), local_port: lp.into() };
        let rules = vec![
            rule("port", "Any", "17870"),
            rule("range", "Any", "10000-20000,5000"),
            rule("llama only", r"D:\x\llama-server.exe", "Any"),
            rule("plinth any port", r"D:\p\plinth.exe", "Any"),
            rule("everything", "Any", "Any"),
            rule("other port", "Any", "443"),
            rule("port of another program", r"D:\x\other.exe", "17870"),
        ];
        let hit: Vec<_> = rules_open_port(&rules, 17870, Some(Path::new(r"D:\P\Plinth.exe"))).into_iter().map(|r| r.name).collect();
        assert_eq!(hit, ["port", "range", "plinth any port"]);
        let hit: Vec<_> = rules_open_port(&rules, 17870, None).into_iter().map(|r| r.name).collect();
        assert_eq!(hit, ["port", "range"]);
        // a rule scoped to the desktop app is the one an installed Plinth has (issue #201)
        let desktop = Path::new(r"D:\Plinth\plinth-desktop.exe");
        let own = vec![FirewallRule { name: "desktop".into(), profile: "Private".into(), program: desktop.display().to_string(), local_port: "17870".into() }];
        assert_eq!(rules_open_port(&own, 17870, Some(desktop)).len(), 1);
        assert!(rules_open_port(&own, 17870, Some(Path::new(r"D:\Plinth\plinth.exe"))).is_empty(), "another program's rule does not open the port");
    }

    #[test]
    fn powershell_json_parses() {
        assert_eq!(parse_rules_json("[]"), Some(vec![]));
        assert_eq!(parse_rules_json(""), Some(vec![]));
        let r = parse_rules_json("\u{feff}[{\"name\":\"Plinth\",\"profile\":\"Private\",\"program\":\"Any\",\"local_port\":\"17870\"}]").unwrap();
        assert_eq!(r[0].local_port, "17870");
        assert!(parse_rules_json("not json").is_none());
    }

    #[test]
    fn virtual_adapters_are_recognised() {
        assert!(looks_virtual("vEthernet (WSL)"));
        assert!(looks_virtual("VMware Virtual Ethernet Adapter for VMnet1"));
        assert!(!looks_virtual("Realtek PCIe GbE Family Controller"));
        assert!(!looks_virtual("Intel(R) Wi-Fi 6E AX211 160MHz"));
    }

    #[cfg(windows)]
    #[test]
    fn this_pc_lists_its_addresses() {
        let a = lan_ipv4_addresses();
        // CI machines without a network adapter list nothing; with one, no loopback may appear
        assert!(a.iter().all(|x| !x.ip.is_loopback() && !x.ip.is_unspecified()));
        assert!(is_local_address("127.0.0.1".parse().unwrap()) && is_local_address("0.0.0.0".parse().unwrap()));
        assert!(!is_local_address("8.8.8.8".parse().unwrap()));
        for x in &a {
            assert!(is_local_address(IpAddr::V4(x.ip)));
        }
    }
}
