//! What the desktop shows next to the remote switch, and what `plinth net` reports: this PC's LAN
//! addresses, and whether Windows Firewall lets the gateway port in.
//!
//! Nothing here changes the firewall. [`check_firewall`] only reads it, and
//! [`firewall_add_rule_command`] only *builds* the `netsh` command; the desktop runs it elevated
//! after the user confirms.
//!
//! The Windows Firewall half is Windows-only by nature. On Linux there is no `netsh` to run and no
//! rule list a standard user can read, so [`net_report`] answers with Linux-native probes (`ip`,
//! `/etc/resolv.conf` or `resolvectl`, a real TCP/HTTP check of the gateway port) and says
//! `unsupported_on_this_platform` where it cannot know, rather than printing a Windows command.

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

/// Why a probe could not answer, and the code the report carries: `missing_tool` when the program (or
/// file) is not installed, `probe_failed` when it ran and gave no usable answer, or
/// `unsupported_on_this_platform` when this platform has no such probe at all.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeFailure {
    pub code: &'static str,
    pub detail: String,
}

/// Up, non-loopback IPv4 addresses, the ones on a real adapter with a default gateway first.
pub fn lan_ipv4_addresses() -> Vec<LanAddress> {
    probe_addresses().0
}

/// The same list with the reason it is empty, when the platform's probe could not run: an empty list
/// alone would read as "this PC has no LAN address" rather than "the tool that would say is missing".
fn probe_addresses() -> (Vec<LanAddress>, Option<ProbeFailure>) {
    let (mut v, detail) = platform::adapters();
    v.sort_by_key(|a| (!a.recommended(), !a.default_route, a.ip));
    (v, detail)
}

/// Gateway URLs for the addresses: `http://192.168.1.20:17870/v1`.
pub fn base_urls(addrs: &[LanAddress], port: u16) -> Vec<String> {
    addrs.iter().map(|a| format!("http://{}:{port}/v1", a.ip)).collect()
}

/// True when `ip` is an address of one of this PC's adapters (or loopback / unspecified), so that a
/// listen address typed by the user can be checked before binding.
pub fn is_local_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_unspecified() || platform::adapters().0.iter().any(|a| a.ip == v4),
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

    /// The IPv4 addresses of the up adapters, read through Windows' own IP Helper API. `None` detail:
    /// the API answered (an empty list on a machine with no adapter is a real answer, not a failure).
    pub fn adapters() -> (Vec<LanAddress>, Option<ProbeFailure>) {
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
                    return (Vec::new(), None);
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
            (out, None)
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::io;

    /// The program the address probe runs (`iproute2`), named in the report so a failure says what is missing.
    pub const SOURCE: &str = "ip";

    /// One run of a program: `ok` is its exit status, `text` is what it wrote to stdout.
    pub struct Output {
        ok: bool,
        status: String,
        text: String,
    }

    fn run(program: &str, args: &[&str]) -> io::Result<Output> {
        let out = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()?;
        Ok(Output { ok: out.status.success(), status: out.status.to_string(), text: String::from_utf8_lossy(&out.stdout).into_owned() })
    }

    /// `tool` is an executable on PATH (a symlink or a file with an execute bit).
    fn on_path(tool: &str) -> bool {
        use std::os::unix::fs::PermissionsExt;
        let Some(path) = std::env::var_os("PATH") else { return false };
        std::env::split_paths(&path).any(|dir| {
            let file = dir.join(tool);
            std::fs::metadata(&file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    }

    /// Linux: the IPv4 addresses of `/proc/net/fib_trie` are the routing table's view of this host, not its
    /// interfaces. The interface list comes from `ip -o addr` when `iproute2` is present (the usual case),
    /// parsed with the same shape the Windows probe returns; without it the report says the tool is missing
    /// rather than answering with an empty list that would read as "no LAN address". Adapter/description
    /// carry the interface name; the default-route flag is answered from `/proc/net/route` (the interface
    /// of the `00000000` destination), which needs no tool.
    pub fn adapters() -> (Vec<LanAddress>, Option<ProbeFailure>) {
        let out = run("ip", &["-o", "addr", "show"]);
        adapters_from(out, default_route_iface().as_deref())
    }

    /// The parse, split from the call so a fixture and a missing tool are tested without a network.
    pub fn adapters_from(out: io::Result<Output>, default_iface: Option<&str>) -> (Vec<LanAddress>, Option<ProbeFailure>) {
        match out {
            Ok(o) if !o.ok => (
                Vec::new(),
                Some(ProbeFailure { code: "probe_failed", detail: format!("`ip -o addr show` exited with {}: iproute2 is installed but its address listing failed.", o.status) }),
            ),
            Ok(o) => (parse_ip_addr(&o.text, default_iface), None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (
                Vec::new(),
                Some(ProbeFailure {
                    code: "missing_tool",
                    detail: "`ip` was not found on PATH: iproute2 is not installed (Debian/Ubuntu: sudo apt install iproute2; Fedora: sudo dnf install iproute).".to_string(),
                }),
            ),
            Err(e) => (Vec::new(), Some(ProbeFailure { code: "probe_failed", detail: format!("`ip` could not be run: {e}") })),
        }
    }

    /// Parses `ip -o addr show` (one address per line) into the shape the Windows probe returns. An
    /// address on `lo` is skipped: loopback is not something another device can use. Link-local
    /// addresses are kept and flagged, exactly as the Windows path does, so the caller can rank them.
    pub fn parse_ip_addr(text: &str, default_iface: Option<&str>) -> Vec<LanAddress> {
        let mut v = Vec::new();
        for line in text.lines() {
            // `6: eth3    inet 192.168.1.152/24 brd 192.168.1.255 scope global noprefixroute eth3\ ...`
            let mut fields = line.split_whitespace();
            let _index = fields.next();
            let iface = fields.next().unwrap_or("").trim_end_matches(':');
            let kind = fields.next().unwrap_or("");
            let addr = fields.next().unwrap_or("");
            if kind != "inet" || iface.is_empty() || iface == "lo" {
                continue;
            }
            let Some(ip_str) = addr.split('/').next() else { continue };
            let Ok(ip) = ip_str.parse::<Ipv4Addr>() else { continue };
            if ip.is_loopback() || ip.is_unspecified() {
                continue;
            }
            v.push(LanAddress {
                ip,
                adapter: iface.to_string(),
                description: iface.to_string(),
                default_route: default_iface == Some(iface),
                likely_virtual: looks_virtual(iface),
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

    /// The DNS resolvers this PC uses: `resolvectl dns` when systemd-resolved answers, `/etc/resolv.conf`
    /// otherwise. `resolvectl` can be installed while no daemon runs (WSL, containers), which is the
    /// second case; when neither answers the report names both instead of inventing a resolver.
    pub fn dns() -> DnsReport {
        let resolvectl = if on_path("resolvectl") { Some(run("resolvectl", &["dns"]).map(|o| o.text)) } else { None };
        let resolv_conf = std::fs::read_to_string("/etc/resolv.conf");
        dns_from(resolvectl, resolv_conf)
    }

    /// The DNS parse, split from the calls so a fixture, a stopped systemd-resolved and a missing
    /// `resolvectl` are all tested without touching this PC's network.
    pub fn dns_from(resolvectl: Option<io::Result<String>>, resolv_conf: io::Result<String>) -> DnsReport {
        let mut why: Vec<String> = Vec::new();
        let resolvectl_installed = resolvectl.is_some();
        match resolvectl {
            Some(Ok(text)) => {
                let nameservers = parse_resolvectl_dns(&text);
                if !nameservers.is_empty() {
                    return DnsReport { source: "resolvectl".into(), nameservers, ok: true, code: None, detail: None };
                }
                why.push("`resolvectl dns` named no nameserver (systemd-resolved is not running)".into());
            }
            Some(Err(e)) => why.push(format!("`resolvectl dns` could not be run: {e}")),
            None => why.push("`resolvectl` was not found on PATH (systemd-resolved is not installed)".into()),
        }
        match resolv_conf {
            Ok(text) => {
                let nameservers = parse_resolv_conf(&text);
                if !nameservers.is_empty() {
                    return DnsReport { source: "resolv.conf".into(), nameservers, ok: true, code: None, detail: None };
                }
                why.push("`/etc/resolv.conf` names no nameserver".into());
                DnsReport { source: "resolv.conf".into(), nameservers: Vec::new(), ok: false, code: Some("probe_failed".into()), detail: Some(why.join("; ")) }
            }
            Err(e) => {
                why.push(format!("`/etc/resolv.conf` could not be read: {e}"));
                let code = if resolvectl_installed { "probe_failed" } else { "missing_tool" };
                DnsReport { source: "none".into(), nameservers: Vec::new(), ok: false, code: Some(code.into()), detail: Some(why.join("; ")) }
            }
        }
    }

    /// `resolvectl dns`: `Global: 1.1.1.1` and `Link 2 (wlan0): 192.168.1.1 8.8.8.8` lines. Only tokens that
    /// parse as an address are kept, so a daemon's error text cannot pass for a resolver.
    pub fn parse_resolvectl_dns(text: &str) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for line in text.lines() {
            let Some((_, tail)) = line.split_once(':') else { continue };
            for token in tail.split_whitespace() {
                if token.parse::<IpAddr>().is_ok() && !v.iter().any(|s| s == token) {
                    v.push(token.to_string());
                }
            }
        }
        v
    }

    /// `nameserver 10.255.255.254` lines of `/etc/resolv.conf`.
    pub fn parse_resolv_conf(text: &str) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for line in text.lines() {
            let line = line.trim_start();
            if line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let mut fields = line.split_whitespace();
            if fields.next() != Some("nameserver") {
                continue;
            }
            let Some(token) = fields.next() else { continue };
            if token.parse::<IpAddr>().is_ok() && !v.iter().any(|s| s == token) {
                v.push(token.to_string());
            }
        }
        v
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use super::*;
    pub const SOURCE: &str = "none";

    pub fn adapters() -> (Vec<LanAddress>, Option<ProbeFailure>) {
        (
            Vec::new(),
            Some(ProbeFailure {
                code: "unsupported_on_this_platform",
                detail: "this platform has no LAN address probe: Plinth reads addresses with the Windows IP Helper API or `ip` on Linux.".to_string(),
            }),
        )
    }

    pub fn dns() -> DnsReport {
        DnsReport {
            source: "none".into(),
            nameservers: Vec::new(),
            ok: false,
            code: Some("unsupported_on_this_platform".into()),
            detail: Some("this platform has no DNS probe: Plinth reads /etc/resolv.conf or resolvectl on Linux.".into()),
        }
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

// ---------------------------------------------------------------------------------------------
// `plinth net`: one platform-aware report

/// How this PC's LAN addresses were read, and why the list is empty when it is. On Windows the
/// addresses come from the IP Helper API and the report keeps the shape it has always had, so this
/// field is Linux-only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddressProbe {
    pub source: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// The DNS resolvers this PC uses, and where that answer came from (`resolvectl`, `resolv.conf` or
/// `none`). A resolver that could not be read is named, never guessed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DnsReport {
    pub source: String,
    pub nameservers: Vec<String>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// A real check of the gateway port: one TCP connection and one HTTP request, not a claim. Any HTTP
/// status proves something answers (`401` means the gateway is up and asks for a key); a refused
/// connection is reported as such.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GatewayProbe {
    /// `127.0.0.1:<port>`
    pub address: String,
    /// A TCP connection to the port was made.
    pub tcp: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// The firewall half of the report. Windows keeps the object it always had (the desktop network card
/// reads it); on any other platform nothing can be read, and that is said plainly instead of printing
/// a `netsh` command that does not exist there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FirewallReport {
    Windows(FirewallStatus),
    Unsupported(UnsupportedFirewall),
}

/// `unsupported_on_this_platform`: this platform has no Windows Firewall to read. `checked` and
/// `rule_exists` stay in the object (false) so a reader of the Windows shape sees "could not check",
/// never "open".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnsupportedFirewall {
    pub port: u16,
    pub checked: bool,
    pub rule_exists: bool,
    pub matching_rules: Vec<FirewallRule>,
    pub supported: bool,
    pub platform: String,
    pub code: String,
    pub detail: String,
}

/// Everything `plinth net` answers about this PC and the gateway port, ready to serialize. The Windows
/// object is `addresses` + `urls` + `firewall` as it always was; on Linux the report adds its platform
/// and the probes it ran (`addresses_probe`, `dns`, `gateway`), so a field that could not be obtained is
/// explicit instead of made up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetReport {
    pub addresses: Vec<LanAddress>,
    pub urls: Vec<String>,
    pub firewall: FirewallReport,
    /// `linux` (or `other`) on the platforms whose probes are added here; absent on Windows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses_probe: Option<AddressProbe>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns: Option<DnsReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gateway: Option<GatewayProbe>,
}

/// What `plinth net` reports for `port` on this platform. Runs the probes once: the same list is printed
/// and serialized.
pub fn net_report(port: u16, program: Option<&Path>) -> NetReport {
    let (addresses, address_failure) = probe_addresses();
    let shown: Vec<LanAddress> = addresses.iter().filter(|a| a.recommended()).cloned().collect();
    let urls = base_urls(&shown, port);
    let firewall = firewall_report(port, program);
    #[cfg(windows)]
    {
        let _ = address_failure;
        NetReport { addresses, urls, firewall, platform: None, addresses_probe: None, dns: None, gateway: None }
    }
    #[cfg(not(windows))]
    {
        let source = platform::SOURCE;
        let addresses_probe = Some(AddressProbe {
            source: source.to_string(),
            ok: address_failure.is_none(),
            code: address_failure.as_ref().map(|f| f.code.to_string()),
            detail: address_failure.map(|f| f.detail),
        });
        NetReport {
            addresses,
            urls,
            firewall,
            platform: Some(crate::platform::HostPlatform::host().word().to_string()),
            addresses_probe,
            dns: Some(platform::dns()),
            gateway: Some(gateway_probe(port, std::time::Duration::from_millis(750))),
        }
    }
}

/// The firewall state of `port` on this platform: the real Windows Firewall read on Windows, and
/// `unsupported_on_this_platform` elsewhere rather than a `netsh` command nobody there can run.
pub fn firewall_report(port: u16, program: Option<&Path>) -> FirewallReport {
    firewall_report_from(port, program, firewall_rules(port))
}

/// [`firewall_report`] over rules the caller already has, or has made up in a test. Rules are a Windows
/// concept: on any other platform they are ignored and the unsupported answer is returned.
pub fn firewall_report_from(port: u16, program: Option<&Path>, rules: Option<Vec<FirewallRule>>) -> FirewallReport {
    #[cfg(windows)]
    {
        FirewallReport::Windows(firewall_status(port, program, rules))
    }
    #[cfg(not(windows))]
    {
        let _ = (program, rules);
        FirewallReport::Unsupported(unsupported_firewall(port))
    }
}

/// The honest Linux answer about the gateway port's firewall: this platform has no Windows Firewall and
/// a standard user cannot read `ufw`, `firewalld` or `nftables` rules, so no state is claimed. It names
/// what to do instead, and never a Windows command.
pub fn unsupported_firewall(port: u16) -> UnsupportedFirewall {
    UnsupportedFirewall {
        port,
        checked: false,
        rule_exists: false,
        matching_rules: Vec::new(),
        supported: false,
        platform: crate::platform::HostPlatform::host().word().to_string(),
        code: "unsupported_on_this_platform".to_string(),
        detail: format!(
            "this platform has no Windows Firewall, and reading the Linux firewall (ufw, firewalld, nftables) needs root, \
             so Plinth claims no firewall state. If other devices cannot connect, allow TCP {port} in this PC's firewall yourself."
        ),
    }
}

/// One TCP connection and one HTTP `GET /health` to `127.0.0.1:<port>`: what actually answers there, not
/// what a rule list says. Short timeouts keep `plinth net` quick when nothing is running.
pub fn gateway_probe(port: u16, timeout: std::time::Duration) -> GatewayProbe {
    use std::io::{BufRead, BufReader, Write};
    let address = format!("127.0.0.1:{port}");
    let mut stream = match std::net::TcpStream::connect_timeout(&std::net::SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port), timeout) {
        Ok(s) => s,
        Err(e) => return GatewayProbe { address, tcp: false, http_status: None, detail: Some(e.to_string()) },
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let request = b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nUser-Agent: plinth-net\r\nConnection: close\r\n\r\n";
    if let Err(e) = stream.write_all(request) {
        return GatewayProbe { address, tcp: true, http_status: None, detail: Some(format!("TCP opened but the request could not be sent: {e}")) };
    }
    let mut line = String::new();
    match BufReader::new(stream).read_line(&mut line) {
        Ok(0) => GatewayProbe { address, tcp: true, http_status: None, detail: Some("TCP opened but the connection closed with no HTTP answer".into()) },
        Ok(_) => {
            let status = line.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok());
            let detail = status.is_none().then(|| format!("TCP opened but the answer was not an HTTP status line: {}", line.trim()));
            GatewayProbe { address, tcp: true, http_status: status, detail }
        }
        Err(e) => GatewayProbe { address, tcp: true, http_status: None, detail: Some(format!("TCP opened but no HTTP answer: {e}")) },
    }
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

    // ---------------------------------------------------------------------------------------------
    // The platform gate: Windows Firewall commands stay on Windows, and Linux says what it cannot
    // know instead of printing one.

    #[cfg(not(windows))]
    #[test]
    fn the_linux_report_is_unsupported_for_the_firewall_and_never_names_netsh() {
        // The rules a Windows query would return are a Windows concept: on Linux they are ignored and
        // the answer is the explicit unsupported object.
        let rule = FirewallRule { name: rule_name(17870), profile: "Private".into(), program: "Any".into(), local_port: "17870".into() };
        let r = firewall_report_from(17870, None, Some(vec![rule]));
        let FirewallReport::Unsupported(u) = &r else { panic!("Linux must not report a Windows Firewall: {r:?}") };
        assert_eq!(u.port, 17870);
        assert!(!u.supported && !u.checked && !u.rule_exists);
        assert_eq!(u.code, "unsupported_on_this_platform");
        assert_eq!(u.platform, crate::platform::HostPlatform::host().word());
        assert!(u.detail.contains("TCP 17870"), "the detail names the port: {}", u.detail);
        // The whole report, serialized the way `plinth net --json` writes it: no Windows command in it.
        let report = net_report(17870, None);
        let text = serde_json::to_string(&report).unwrap();
        for forbidden in ["netsh", "Get-Net", "PowerShell", "PowerShell", "HKEY"] {
            assert!(!text.contains(forbidden), "{forbidden} must not reach Linux: {text}");
        }
        assert_eq!(report.platform.as_deref(), Some(crate::platform::HostPlatform::host().word()));
        assert!(report.addresses_probe.is_some(), "the address probe says how it read (or failed to read) the list");
        assert!(report.dns.is_some());
        assert!(report.gateway.is_some());
    }
    
    #[cfg(windows)]
    #[test]
    fn windows_keeps_its_report_shape() {
        let rule = FirewallRule { name: rule_name(17870), profile: "Private".into(), program: "Any".into(), local_port: "17870".into() };
        let r = firewall_report_from(17870, None, Some(vec![rule]));
        let FirewallReport::Windows(s) = &r else { panic!("Windows must report the Windows Firewall: {r:?}") };
        assert!(s.checked && s.rule_exists);
        assert!(s.add_rule.command_line.starts_with("netsh "));
        let report = net_report(17870, None);
        let json = serde_json::to_value(&report).unwrap();
        // exactly the keys it always had
        let keys: Vec<_> = json.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["addresses", "firewall", "urls"], "Windows JSON keeps its shape: {json}");
        assert!(json["firewall"]["add_rule"]["command_line"].as_str().is_some_and(|c| c.starts_with("netsh ")));
    }

    #[test]
    fn the_gateway_probe_opens_a_real_connection_and_says_so() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
            let mut request = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            request.read_line(&mut line).unwrap();
            assert!(line.starts_with("GET /health "), "{line}");
            // Consume the headers even if they arrive in another read. Closing
            // the test socket with unread bytes can reset it instead of yielding
            // a clean HTTP response.
            loop {
                line.clear();
                assert_ne!(request.read_line(&mut line).unwrap(), 0, "request ended before the blank line");
                if line == "\r\n" {
                    break;
                }
            }
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").unwrap();
        });
        let p = gateway_probe(port, std::time::Duration::from_secs(2));
        assert!(p.tcp, "{p:?}");
        assert_eq!(p.http_status, Some(200), "{p:?}");
        assert_eq!(p.address, format!("127.0.0.1:{port}"));
        assert!(p.detail.is_none(), "{p:?}");
        server.join().unwrap();
        // the listener is gone: a real check says nothing answers, it does not guess
        let p = gateway_probe(port, std::time::Duration::from_millis(500));
        assert!(!p.tcp && p.http_status.is_none(), "{p:?}");
        assert!(p.detail.is_some());
    }

    // ---------------------------------------------------------------------------------------------
    // Linux fixtures: the parse of a real `ip -o addr show` and `/etc/resolv.conf`, and the answer when
    // iproute2 or resolvectl is not installed.

    #[cfg(target_os = "linux")]
    #[test]
    fn ip_output_is_parsed_into_the_windows_shape() {
        // taken from `ip -o addr show` in the Plinth-Linux WSL distro (WSL's own 10.255.255.254 on lo is skipped)
        let text = "\
1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever preferred_lft forever\n\
1: lo    inet 10.255.255.254/32 brd 10.255.255.254 scope global lo\\       valid_lft forever preferred_lft forever\n\
1: lo    inet6 ::1/128 scope host \\       valid_lft forever preferred_lft forever\n\
2: eth0    inet 198.18.0.1/30 brd 198.18.0.3 scope global noprefixroute eth0\\       valid_lft forever preferred_lft forever\n\
5: eth2    inet 100.119.28.90/32 brd 100.119.28.90 scope global noprefixroute eth2\\       valid_lft forever preferred_lft forever\n\
6: eth3    inet 192.168.1.152/24 brd 192.168.1.255 scope global noprefixroute eth3\\       valid_lft forever preferred_lft forever\n\
6: eth3    inet6 fe80::189b:4dee:8302:4d44/64 scope link nodad noprefixroute \\       valid_lft forever preferred_lft forever\n";
        let v = super::platform::parse_ip_addr(text, Some("eth0"));
        let ips: Vec<_> = v.iter().map(|a| (a.ip.to_string(), a.adapter.as_str(), a.default_route, a.link_local)).collect();
        assert_eq!(ips, [("198.18.0.1".to_string(), "eth0", true, false), ("100.119.28.90".to_string(), "eth2", false, false), ("192.168.1.152".to_string(), "eth3", false, false)]);
        assert!(v.iter().all(|a| a.description == a.adapter), "the interface name is the description on Linux");
        // a link-local address is kept and flagged (a rule can reach it, another device usually cannot)
        let ll = super::platform::parse_ip_addr("2: eth0    inet 169.254.10.20/16 brd 169.254.10.255 scope link", None);
        assert_eq!(ll.len(), 1);
        assert!(ll[0].link_local && !ll[0].recommended());
        assert!(super::platform::parse_ip_addr("garbage", None).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn without_iproute2_the_report_says_the_package_is_missing_instead_of_listing_nothing() {
        // what a spawn of `ip` answers when the package is not installed (the smoke image case)
        let (addresses, failure) = super::platform::adapters_from(Err(std::io::Error::from(std::io::ErrorKind::NotFound)), Some("eth0"));
        assert!(addresses.is_empty());
        let f = failure.expect("the missing tool is named");
        assert_eq!(f.code, "missing_tool");
        assert!(f.detail.contains("iproute2"), "{}", f.detail);
        assert!(f.detail.contains("`ip` was not found on PATH"), "{}", f.detail);
        // the JSON of a report with no `ip` still says why it is empty
        let probe = AddressProbe { source: super::platform::SOURCE.to_string(), ok: false, code: Some(f.code.to_string()), detail: Some(f.detail.clone()) };
        let json = serde_json::to_value(&probe).unwrap();
        assert_eq!(json["ok"], serde_json::json!(false));
        assert_eq!(json["code"], serde_json::json!("missing_tool"));
        assert!(json["detail"].as_str().unwrap().contains("iproute2"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dns_prefers_resolvectl_then_resolv_conf_and_names_both_when_neither_answers() {
        // systemd-resolved answers: its view wins, the link name is not a resolver
        let resolvectl = "Global: 1.1.1.1\nLink 2 (wlan0): 192.168.1.1 8.8.8.8\nLink 3 (eth0): 192.168.1.1\nFailed to get global DNS configuration: No such file or directory\n";
        let d = super::platform::dns_from(Some(Ok(resolvectl.to_string())), Err(std::io::Error::from(std::io::ErrorKind::NotFound)));
        assert_eq!(d.source, "resolvectl");
        assert_eq!(d.nameservers, ["1.1.1.1", "192.168.1.1", "8.8.8.8"]);
        assert!(d.ok && d.code.is_none());
        // resolvectl installed but no daemon (WSL): /etc/resolv.conf answers
        let conf = "# This file was automatically generated by WSL\nnameserver 10.255.255.254\nsearch tail99ffdb.ts.net\n";
        let d = super::platform::dns_from(Some(Err(std::io::Error::other("sd_bus_open_system: No such file or directory"))), Ok(conf.to_string()));
        assert_eq!(d.source, "resolv.conf");
        assert_eq!(d.nameservers, ["10.255.255.254"]);
        assert!(d.ok, "{d:?}");
        // resolvectl not installed and no resolv.conf: missing_tool, naming both
        let d = super::platform::dns_from(None, Err(std::io::Error::from(std::io::ErrorKind::NotFound)));
        assert!(!d.ok);
        assert_eq!(d.source, "none");
        assert_eq!(d.code.as_deref(), Some("missing_tool"));
        let detail = d.detail.unwrap();
        assert!(detail.contains("resolvectl")
            && detail.contains("/etc/resolv.conf"),
            "{detail}"
        );
        // a resolv.conf with no nameserver line is a failed probe, not a missing tool
        let d = super::platform::dns_from(Some(Err(std::io::Error::other("no daemon"))), Ok("# empty\n".to_string()));
        assert!(!d.ok);
        assert_eq!(d.code.as_deref(), Some("probe_failed"));
        assert!(d.detail.unwrap().contains("names no nameserver"));
    }
}
