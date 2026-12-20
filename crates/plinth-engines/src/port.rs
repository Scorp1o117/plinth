//! Port reservations and listening-socket ownership proof (`docs/instances-v1.md` section 3).
//!
//! Two rules live here, both from the publish gate:
//!
//! * **Allocation is a reservation, not a guess.** [`PortRegistry`] hands one candidate port to one
//!   launch at a time: a port the registry holds is never handed out again, so two starts racing each
//!   other (two instances, or a proof retry racing a first attempt) cannot receive the same candidate.
//!   [`crate::supervisor::free_port`] still picks the number (bind `127.0.0.1:0`, read it back,
//!   close); the registry is what makes the pick exclusive until the launch either publishes, fails
//!   or stops. A reservation is an in-memory value owned by the launch that made it — nothing here is
//!   persisted, because a port belongs to one launch and the instance file's `port` is diagnostics
//!   only (section 1.2).
//! * **Proof of ownership, then publish.** A 200 on the assigned port proves nothing: between
//!   `free_port()` and the engine's own `bind`, a stranger may have taken the candidate and be the
//!   one answering. [`prove_port_ownership`] asks the kernel who is listening on the port and
//!   compares that pid with the pids this launch claims (the child, plus its Job Object / process
//!   group recorded at spawn). Only an exact match publishes. Anything else — a foreign pid, or no
//!   association the OS will give this process — is *unproven*, never "probably ours": the caller
//!   tears the launch down, retries the allocation once, and then fails with
//!   `instance_port_unowned` (section 3). The socket's identity is not its owner: an inode, a
//!   `SO_COOKIE` or a uid names the socket, never the pid holding it, so none of them is proof —
//!   the inode→fd association on Linux and the `dwOwningPid` row on Windows are the proof.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex as StdMutex;
use std::time::{Duration, Instant};

/// How long a reservation may sit unused before [`PortRegistry::acquire`] prunes it. A launch holds
/// its reservation from allocation until it publishes, fails or stops, and the watcher that owns the
/// child releases it on every one of those paths; the TTL is only the backstop for a reservation
/// whose owner vanished without releasing (a dropped future), so a leaked candidate cannot stay
/// unusable forever. Fifteen minutes is far longer than any start's allocation window.
pub const RESERVATION_TTL: Duration = Duration::from_secs(15 * 60);

/// Upper bound on allocation attempts inside one [`PortRegistry::acquire`] call: each attempt asks
/// the kernel for a fresh port and checks it against the reservations held. The bound turns a
/// pathological machine (every candidate taken) into an error instead of an infinite loop.
const MAX_ACQUIRE_ATTEMPTS: usize = 256;

/// One launch's hold on one candidate port. The launch that acquired it releases it exactly once —
/// on publish failure, on stop, on crash finalisation — via [`PortRegistry::release`]; releasing is
/// idempotent by id, so a double release (or a release after the TTL prune) is a no-op, never the
/// release of somebody else's later reservation on the same port.
#[derive(Debug, Clone)]
pub struct Reservation {
    id: u64,
    port: u16,
    alias: String,
    acquired_at: Instant,
}

impl Reservation {
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The instance alias that holds this reservation (diagnostics and error sentences).
    pub fn alias(&self) -> &str {
        &self.alias
    }
}

/// Hands out candidate loopback ports to concurrent starts, one at a time each
/// (`docs/instances-v1.md` section 3, "Allocation is a reservation").
///
/// One registry is shared by the runners of one host process (a gateway), the same way the gateway
/// client is shared: the registry itself holds no per-instance state — only the set of ports
/// currently reserved, each tagged with the reservation that owns it. Two registries in one process
/// would not see each other's reservations (that is the caller's choice to make, and tests make it
/// deliberately); a runner's own state (child, job, port, logs) never lives here.
#[derive(Debug)]
pub struct PortRegistry {
    held: StdMutex<HashMap<u16, Reservation>>,
    next_id: AtomicU64,
}

impl Default for PortRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PortRegistry {
    pub fn new() -> Self {
        Self {
            held: StdMutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
        }
    }

    /// Reserves a fresh candidate port for `alias`: asks the kernel for a free loopback port
    /// ([`crate::supervisor::free_port`]) and records it under a new reservation id, retrying with a
    /// new candidate whenever the kernel's pick is already held by a concurrent start. The port is
    /// only reserved until the engine binds it — the ownership proof
    /// ([`prove_port_ownership`]) is what closes that window at publish time.
    pub async fn acquire(&self, alias: &str) -> std::io::Result<Reservation> {
        let mut last_err: Option<std::io::Error> = None;
        for _ in 0..MAX_ACQUIRE_ATTEMPTS {
            // The candidate is chosen and recorded while holding the lock, so two racing acquires
            // can never record the same candidate: the second one sees the first one's entry and
            // picks again.
            let picked = {
                let mut held = self.held.lock().unwrap_or_else(|p| p.into_inner());
                let now = Instant::now();
                held.retain(|_, r| now.duration_since(r.acquired_at) < RESERVATION_TTL);
                match crate::supervisor::free_port() {
                    Ok(port) if !held.contains_key(&port) => {
                        let reservation = Reservation {
                            id: self.next_id.fetch_add(1, Ordering::Relaxed),
                            port,
                            alias: alias.to_string(),
                            acquired_at: now,
                        };
                        held.insert(port, reservation.clone());
                        Some(Ok(reservation))
                    }
                    Ok(_) => None, // already held by a racing start: pick again
                    Err(e) => Some(Err(e)),
                }
            };
            match picked {
                Some(Ok(r)) => return Ok(r),
                Some(Err(e)) => last_err = Some(e),
                None => {}
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Err(last_err.unwrap_or_else(|| {
            std::io::Error::other("no free loopback port could be reserved; every candidate offered by the kernel was already held by a concurrent start")
        }))
    }

    /// Gives a reservation back. Only the reservation that owns the port can release it: a stale
    /// handle (already released, or pruned by the TTL and re-acquired by another launch) leaves the
    /// current holder untouched.
    pub fn release(&self, reservation: &Reservation) {
        let mut held = self.held.lock().unwrap_or_else(|p| p.into_inner());
        if held
            .get(&reservation.port)
            .is_some_and(|r| r.id == reservation.id)
        {
            held.remove(&reservation.port);
        }
    }

    /// Whether `port` is currently reserved by some launch in this registry.
    pub fn is_reserved(&self, port: u16) -> bool {
        self.held
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&port)
    }

    /// How many reservations are held now (tests and diagnostics: a failed start must leave the
    /// registry empty, a running instance holds exactly its own).
    pub fn len(&self) -> usize {
        self.held.lock().unwrap_or_else(|p| p.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ---------------------------------------------------------------------------------------------
// ownership proof
// ---------------------------------------------------------------------------------------------

/// What the kernel says about the listening socket on an assigned port, compared with the pids a
/// launch claims to own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortOwnership {
    /// The socket on the port is held by `pid`, which is one of the launch's own pids. The only
    /// answer that may publish a route.
    Owned { pid: u32 },
    /// Something is listening on the port, but its pid is not this launch's. `pid` is the owner's
    /// when the OS names it (`None` when a socket exists but no holder could be read).
    Foreign { pid: Option<u32> },
    /// The association between the socket and any pid cannot be made from this process (unreadable
    /// `/proc`, a hardened kernel, a platform with no proof): the unverified case. It is treated
    /// exactly like a foreign owner — no route is published on "probably ours".
    Unproven { reason: String },
}

impl PortOwnership {
    /// Only [`PortOwnership::Owned`] may publish.
    pub fn is_owned(&self) -> bool {
        matches!(self, PortOwnership::Owned { .. })
    }

    /// The pid that owns the port when the OS names one (the launch's own pid when owned, the
    /// stranger's when foreign).
    pub fn owner_pid(&self) -> Option<u32> {
        match self {
            PortOwnership::Owned { pid } | PortOwnership::Foreign { pid: Some(pid) } => Some(*pid),
            _ => None,
        }
    }

    /// One sentence for a failure: names the port, the owner when known and the pids the launch
    /// claimed, so a person (and the `instance_port_unowned` answer) can see whose socket it is.
    pub fn describe(&self, port: u16, claimed: &[u32]) -> String {
        let claimed = claimed
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        match self {
            PortOwnership::Owned { pid } => {
                format!("port {port} is owned by this launch (pid {pid}); pids this launch claims: {claimed}")
            }
            PortOwnership::Foreign { pid: Some(pid) } => {
                format!("port {port} is owned by pid {pid}, which is not part of this launch (pids this launch claims: {claimed}); the engine was not published on a port it does not own")
            }
            PortOwnership::Foreign { pid: None } => {
                format!("something is listening on port {port} but its owner could not be read, and this launch claims pids {claimed}; ownership cannot be proven, so nothing was published")
            }
            PortOwnership::Unproven { reason } => {
                format!("the owner of port {port} cannot be proven ({reason}; pids this launch claims: {claimed}), so nothing was published")
            }
        }
    }
}

/// Proves (or fails to prove) that the listening socket on `port` belongs to this launch: reads the
/// port's owner from the kernel and compares it with `claimed_pids` — the child pid and every pid
/// recorded at spawn (its Job Object on Windows, its process group on Linux), never "a pid that
/// looks alive".
///
/// Synchronous and brief (one table read); callers on an async path run it under `spawn_blocking`.
/// The answer is never a softer "probably ours": `Owned` requires the kernel's pid to be in
/// `claimed_pids`, `Foreign` is a socket owned by somebody else, and every unreadable association
/// is `Unproven`.
pub fn prove_port_ownership(port: u16, claimed_pids: &[u32]) -> PortOwnership {
    #[cfg(windows)]
    {
        return prove_windows(port, claimed_pids);
    }
    #[cfg(target_os = "linux")]
    {
        return prove_linux(port, claimed_pids);
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (port, claimed_pids);
        PortOwnership::Unproven {
            reason: format!(
                "this platform ({}) has no way to read a listening socket's owner, so Plinth cannot prove the port is this launch's",
                std::env::consts::OS
            ),
        }
    }
}

fn ownership_for(pid: u32, claimed_pids: &[u32]) -> PortOwnership {
    if claimed_pids.contains(&pid) {
        PortOwnership::Owned { pid }
    } else {
        PortOwnership::Foreign { pid: Some(pid) }
    }
}

/// Windows: `GetExtendedTcpTable(TCP_TABLE_OWNER_PID_ALL)` — the row itself carries the owning pid,
/// so the row *is* the association; the comparison against the launch's claimed pids (the child or
/// any pid in its Job Object) is the proof. When several IPv4 listeners share the port, an empty
/// loopback handshake is checked against the accepted connection, and the port stays unproven
/// because future connections cannot be attributed to one listener.
#[cfg(windows)]
fn prove_windows(port: u16, claimed_pids: &[u32]) -> PortOwnership {
    match windows_listener_pids(port) {
        None => PortOwnership::Unproven {
            reason: "the TCP owner table could not be read (GetExtendedTcpTable failed)".into(),
        },
        Some(pids) if pids.is_empty() => PortOwnership::Unproven {
            reason: format!("no process is listening on 127.0.0.1:{port} yet"),
        },
        Some(pids) if pids.len() == 1 => ownership_for(pids[0], claimed_pids),
        Some(pids) => {
            let reason = match probe_windows_owner(port) {
                Some(pid) if pids.contains(&pid) => format!(
                    "multiple IPv4 listeners share port {port} (pids {}); the IPv4 loopback handshake reached pid {pid}, but future connections cannot be attributed to one listener",
                    format_pids(&pids)
                ),
                Some(pid) => format!(
                    "multiple IPv4 listeners share port {port} (pids {}); the IPv4 loopback handshake reached pid {pid}, which is not one of those listeners",
                    format_pids(&pids)
                ),
                None => format!(
                    "multiple IPv4 listeners share port {port} (pids {}); the IPv4 loopback handshake could not be attributed to one listener",
                    format_pids(&pids)
                ),
            };
            PortOwnership::Unproven { reason }
        }
    }
}

fn format_pids(pids: &[u32]) -> String {
    pids.iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// All pids with a LISTEN row for `port` in the IPv4 table (loopback or wildcard). `Some(empty)`
/// means the table was read and nothing listens; `None` means the table itself could not be read.
#[cfg(windows)]
fn windows_listener_pids(port: u16) -> Option<Vec<u32>> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
    };
    use windows_sys::Win32::Networking::WinSock::AF_INET;
    // MIB_TCP_STATE_LISTEN from winnt.h (windows-sys does not export the state enum's values).
    const MIB_TCP_STATE_LISTEN: u32 = 2;
    // 127.0.0.1 as the row stores it (network byte order in a u32 on a little-endian host), and
    // 0.0.0.0: a listener on either address holds the candidate port just the same.
    const LOOPBACK: u32 = 0x0100_007f;
    const WILDCARD: u32 = 0;

    // SAFETY: the two-call pattern (size query, then fill): `buf` outlives both calls and matches
    // the returned byte count. A table that grows between the calls answers ERROR_INSUFFICIENT_BUFFER
    // again, which the retry loop absorbs (at most a few rounds; the table is small).
    unsafe {
        let mut needed: u32 = 0;
        for _ in 0..4 {
            let _rc = GetExtendedTcpTable(
                std::ptr::null_mut(),
                &mut needed,
                0,
                AF_INET as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            );
            if needed == 0 {
                return None;
            }
            let mut buf = vec![0u8; needed as usize];
            let rc_slots = GetExtendedTcpTable(
                buf.as_mut_ptr() as *mut _,
                &mut needed,
                0,
                AF_INET as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            );
            if rc_slots != 0 {
                if needed == 0 {
                    return None;
                }
                continue; // the table grew: size and retry
            }
            let count = u32::from_ne_bytes(buf[0..4].try_into().ok()?) as usize;
            let rows = std::slice::from_raw_parts(
                buf.as_ptr().add(4) as *const MIB_TCPROW_OWNER_PID,
                count.min((buf.len() - 4) / std::mem::size_of::<MIB_TCPROW_OWNER_PID>()),
            );
            let mut pids = Vec::new();
            for row in rows {
                if row.dwState != MIB_TCP_STATE_LISTEN {
                    continue;
                }
                // dwLocalPort is in network byte order; dwLocalAddr is 127.0.0.1 or 0.0.0.0.
                let local_port = u16::from_be((row.dwLocalPort & 0xffff) as u16);
                if local_port == port
                    && (row.dwLocalAddr == LOOPBACK || row.dwLocalAddr == WILDCARD)
                    && !pids.contains(&row.dwOwningPid)
                {
                    pids.push(row.dwOwningPid);
                }
            }
            return Some(pids);
        }
        None
    }
}

/// The owner pid of the accepted IPv4 loopback connection to `peer`, if the table names it.
#[cfg(windows)]
fn windows_owner_pid(port: u16, peer: Option<u16>) -> Option<Option<u32>> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
    };
    use windows_sys::Win32::Networking::WinSock::AF_INET;
    let Some(peer) = peer else {
        return windows_listener_pids(port).map(|pids| pids.first().copied());
    };
    const LOOPBACK: u32 = 0x0100_007f;
    unsafe {
        let mut needed: u32 = 0;
        for _ in 0..4 {
            let _rc = GetExtendedTcpTable(
                std::ptr::null_mut(),
                &mut needed,
                0,
                AF_INET as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            );
            if needed == 0 {
                return None;
            }
            let mut buf = vec![0u8; needed as usize];
            let rc_slots = GetExtendedTcpTable(
                buf.as_mut_ptr() as *mut _,
                &mut needed,
                0,
                AF_INET as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            );
            if rc_slots != 0 {
                if needed == 0 {
                    return None;
                }
                continue;
            }
            let count = u32::from_ne_bytes(buf[0..4].try_into().ok()?) as usize;
            let rows = std::slice::from_raw_parts(
                buf.as_ptr().add(4) as *const MIB_TCPROW_OWNER_PID,
                count.min((buf.len() - 4) / std::mem::size_of::<MIB_TCPROW_OWNER_PID>()),
            );
            for row in rows {
                if row.dwState == 5
                    && row.dwLocalAddr == LOOPBACK
                    && row.dwRemoteAddr == LOOPBACK
                    && u16::from_be(row.dwLocalPort as u16) == port
                    && u16::from_be(row.dwRemotePort as u16) == peer
                {
                    return Some(Some(row.dwOwningPid));
                }
            }
            return Some(None);
        }
        None
    }
}

#[cfg(windows)]
fn probe_windows_owner(port: u16) -> Option<u32> {
    let stream = std::net::TcpStream::connect_timeout(
        &(std::net::Ipv4Addr::LOCALHOST, port).into(),
        Duration::from_millis(100),
    )
    .ok()?;
    let peer = stream.local_addr().ok()?.port();
    let mut owner = None;
    for _ in 0..20 {
        if let Some(Some(pid)) = windows_owner_pid(port, Some(peer)) {
            owner = Some(pid);
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(stream);
    owner
}

// /proc prints each 32-bit word in native byte order, including mapped IPv4.
#[cfg(any(target_os = "linux", test))]
fn proc_loopback(mapped: bool) -> String {
    let ip = u32::from_ne_bytes(std::net::Ipv4Addr::LOCALHOST.octets());
    if mapped {
        format!("0000000000000000{:08X}{ip:08X}", 0xffff_u32.to_be())
    } else {
        format!("{ip:08X}")
    }
}

/// Check the server end of an already-connected loopback socket before sending
/// any user data. A fresh listener on the same port cannot inherit this stream.
pub(crate) fn owns_connection(port: u16, peer: u16, pids: &[u32]) -> bool {
    #[cfg(windows)]
    {
        matches!(windows_owner_pid(port, Some(peer)), Some(Some(pid)) if pids.contains(&pid))
    }
    #[cfg(target_os = "linux")]
    {
        find_connection_inodes(port, peer).into_iter().any(|inode| {
            let target = format!("socket:[{inode}]");
            pids.iter().any(|&pid| fd_links_to(pid, &target))
        })
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (port, peer, pids);
        false
    }
}

/// Inodes of established loopback connections from `port` back to `peer`, matching both the
/// native IPv4 table and the IPv4-mapped IPv6 table. Exact addresses, ports and state 01 only.
#[cfg(target_os = "linux")]
fn find_connection_inodes(port: u16, peer: u16) -> Vec<String> {
    let mut out = Vec::new();
    for (file, mapped) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
        let Ok(table) = std::fs::read_to_string(file) else {
            continue;
        };
        let ip = proc_loopback(mapped);
        let local = format!("{ip}:{port:04X}");
        let remote = format!("{ip}:{peer:04X}");
        for line in table.lines().skip(1) {
            let mut fields = line.split_whitespace().skip(1);
            if fields.next() == Some(local.as_str())
                && fields.next() == Some(remote.as_str())
                && fields.next() == Some("01")
            {
                if let Some(inode) = fields.nth(5) {
                    if inode != "0" && !out.iter().any(|x| x == inode) {
                        out.push(inode.to_string());
                    }
                }
            }
        }
    }
    out
}

/// The unique pid holding the accepted loopback connection, if it can be attributed exactly.
#[cfg(target_os = "linux")]
fn connection_owner(port: u16, peer: u16) -> Option<u32> {
    let inodes = find_connection_inodes(port, peer);
    if inodes.len() != 1 {
        return None;
    }
    pid_holding_inode(&inodes[0], &[])
}

/// Bounded empty loopback handshake: the connection carries no bytes; its server-side inode is
/// mapped to the accepting process before the stream is dropped.
#[cfg(target_os = "linux")]
fn probe_loopback_owner(port: u16) -> Option<u32> {
    let stream = std::net::TcpStream::connect_timeout(
        &(std::net::Ipv4Addr::LOCALHOST, port).into(),
        Duration::from_millis(100),
    )
    .ok()?;
    let peer = stream.local_addr().ok()?.port();
    let mut owner = None;
    for _ in 0..20 {
        if let Some(pid) = connection_owner(port, peer) {
            owner = Some(pid);
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(stream);
    owner
}

/// Linux precedence for listeners that can receive an IPv4 `127.0.0.1` connection. The kernel
/// selects the most specific matching address before wildcards, and IPv4 sockets before an
/// IPv6 dual-stack wildcard (verified on the target WSL kernel in `evidence/kernel-bind-probe.txt`).
/// Lower numbers win.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Ipv4ListenerTier {
    ExactV4 = 1,
    ExactMapped = 2,
    WildcardV4 = 3,
    WildcardV6 = 4,
}

/// The LISTEN rows that can actually compete for an IPv4 loopback connection on `port`.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug)]
struct LinuxCandidateSet<'a> {
    /// Rows whose IPv4 capability is known, at the highest priority tier present.
    known: Vec<&'a ListenSocket>,
    /// IPv6 wildcard rows whose `IPV6_V6ONLY` could not be read and that can still compete.
    unknown: Vec<&'a ListenSocket>,
}

/// Classify `/proc/net/tcp*` LISTEN rows by the address the kernel would choose for a connection
/// to `127.0.0.1`. Sibling listeners that cannot receive that destination (`::1`, IPv6-only
/// wildcards, other addresses) and lower-priority wildcards behind an exact listener are dropped;
/// rows at the winning tier are all kept so distinct pids still reject as ambiguous.
#[cfg(any(target_os = "linux", test))]
fn select_linux_candidates<'a>(
    rows: &'a [ListenSocket],
    diag: Option<&HashMap<String, bool>>,
) -> LinuxCandidateSet<'a> {
    let mut tiers: Vec<(Ipv4ListenerTier, &'a ListenSocket)> = Vec::new();
    let mut unknown: Vec<&'a ListenSocket> = Vec::new();
    for row in rows {
        let tier = if row.v6 {
            if is_tcp6_wildcard(&row.ip) {
                match diag.and_then(|map| map.get(&row.inode).copied()) {
                    Some(false) => Some(Ipv4ListenerTier::WildcardV6),
                    Some(true) => None,
                    None => {
                        unknown.push(row);
                        None
                    }
                }
            } else if row.ip == proc_loopback(true) {
                Some(Ipv4ListenerTier::ExactMapped)
            } else if row.ip == mapped_wildcard() {
                Some(Ipv4ListenerTier::WildcardV6)
            } else {
                None
            }
        } else if row.ip == proc_loopback(false) {
            Some(Ipv4ListenerTier::ExactV4)
        } else if row.ip == "00000000" {
            Some(Ipv4ListenerTier::WildcardV4)
        } else {
            None
        };
        if let Some(tier) = tier {
            tiers.push((tier, row));
        }
    }
    let Some(best) = tiers.iter().map(|(tier, _)| *tier).min() else {
        return LinuxCandidateSet { known: Vec::new(), unknown };
    };
    let known: Vec<&ListenSocket> = tiers
        .into_iter()
        .filter(|(tier, _)| *tier == best)
        .map(|(_, row)| row)
        .collect();
    // A known exact or IPv4 wildcard listener outranks an IPv6 wildcard even when its
    // IPV6_V6ONLY flag is unknown; an unknown wildcard can only matter at the lowest tier.
    let unknown = if best < Ipv4ListenerTier::WildcardV6 {
        Vec::new()
    } else {
        unknown
    };
    LinuxCandidateSet { known, unknown }
}

/// Linux: read every LISTEN row for the port, keep only listeners the kernel can choose for
/// `127.0.0.1` at the winning address-priority tier, and map those sockets to pids. A unique
/// owner at a known tier is proven directly by inode->fd->pid without requiring the listener to
/// accept a probe connection. Only an IPv6 wildcard whose `IPV6_V6ONLY` cannot be read still uses
/// the bounded empty handshake to distinguish dual-stack from IPv6-only. Ambiguous or unreadable
/// ownership stays unproven.
#[cfg(target_os = "linux")]
fn prove_linux(port: u16, claimed_pids: &[u32]) -> PortOwnership {
    let mut rows = Vec::new();
    let mut saw_table = false;
    for (file, v6) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
        if let Ok(text) = std::fs::read_to_string(file) {
            saw_table = true;
            rows.extend(listening_rows(&text, port, v6));
        }
    }
    if !saw_table {
        return PortOwnership::Unproven {
            reason: "neither /proc/net/tcp nor /proc/net/tcp6 could be read, so the listening socket cannot be identified".into(),
        };
    }
    if rows.is_empty() {
        return PortOwnership::Unproven {
            reason: format!("no process is listening on port {port} yet"),
        };
    }
    // /proc omits sk_bound_dev_if. An exact bind on another device must not
    // hide a wildcard that actually receives loopback traffic.
    let mut diag = HashMap::new();
    for v6 in [false, true] {
        if rows.iter().any(|row| row.v6 == v6) {
            if let Some(entries) = listener_diag(port, v6) {
                diag.extend(entries);
            }
        }
    }
    // Keep the existing single-listener fallback when SOCK_DIAG is unavailable.
    // With competing addresses, /proc alone cannot prove which tier wins.
    rows.retain(|row| {
        row.ip == proc_loopback(row.v6)
            || if row.v6 {
                is_tcp6_wildcard(&row.ip) || row.ip == mapped_wildcard()
            } else {
                row.ip == "00000000"
            }
    });
    if rows.len() > 1 && rows.iter().any(|row| !diag.contains_key(&row.inode)) {
        return PortOwnership::Unproven {
            reason: format!("cannot verify the bound interfaces of shared listeners on port {port}"),
        };
    }
    // Linux LOOPBACK_IFINDEX is 1 in each network namespace. Zero means unbound.
    const LOOPBACK_IFINDEX: u32 = 1;
    let mut v6only = HashMap::new();
    rows.retain(|row| match diag.get(&row.inode) {
        Some(info) => {
            if let Some(value) = info.v6only {
                v6only.insert(row.inode.clone(), value);
            }
            matches!(info.ifindex, 0 | LOOPBACK_IFINDEX)
        }
        None => true,
    });
    let candidates = select_linux_candidates(&rows, Some(&v6only));
    if candidates.known.is_empty() && candidates.unknown.is_empty() {
        return PortOwnership::Unproven {
            reason: format!(
                "no IPv4 loopback listener is listening on port {port} (IPv6-only listeners cannot receive 127.0.0.1)"
            ),
        };
    }
    let mut competing: Vec<&ListenSocket> = Vec::new();
    competing.extend(candidates.known.iter().copied());
    competing.extend(candidates.unknown.iter().copied());
    let mut owners: Vec<u32> = Vec::new();
    for row in &competing {
        match pid_holding_inode(&row.inode, claimed_pids) {
            Some(pid) => {
                if !owners.contains(&pid) {
                    owners.push(pid);
                }
            }
            None => {
                return PortOwnership::Unproven {
                    reason: format!(
                        "the IPv4 listener on port {port} has inode {}, but no process this Plinth can see holds it (unreadable /proc, hidepid, or a socket inherited outside the launch); a socket's identity is not its owner",
                        row.inode
                    ),
                }
            }
        }
    }
    if owners.len() > 1 {
        let reason = if candidates.known.is_empty() {
            format!(
                "multiple listeners share port {port} (visible pids {}), and IPV6_V6ONLY diagnostics are unavailable, so IPv4 loopback ownership cannot be confirmed",
                format_pids(&owners)
            )
        } else {
            format!(
                "multiple IPv4 listeners share port {port} (pids {}); cannot prove one owner for loopback connections",
                format_pids(&owners)
            )
        };
        return PortOwnership::Unproven { reason };
    }
    let expected = owners[0];
    // Only unclassified wildcard(s) with no known IPv4-capable listener need the handshake: it
    // proves whether the wildcard is dual-stack and which process accepts IPv4. A known unique
    // owner is already pinned by the kernel table and needs no accept to publish.
    if candidates.known.is_empty() {
        return finish_linux_probe(port, expected, claimed_pids);
    }
    ownership_for(expected, claimed_pids)
}

#[cfg(target_os = "linux")]
fn finish_linux_probe(port: u16, expected: u32, claimed_pids: &[u32]) -> PortOwnership {
    match probe_loopback_owner(port) {
        Some(pid) if pid == expected => ownership_for(expected, claimed_pids),
        Some(pid) => PortOwnership::Unproven {
            reason: format!(
                "the selected listener on port {port} is owned by pid {expected}, but the IPv4 loopback connection was accepted by pid {pid}; refusing to pin an unconfirmed owner"
            ),
        },
        None => PortOwnership::Unproven {
            reason: format!(
                "the IPv4 loopback handshake to port {port} failed or could not be attributed to the selected listener (pid {expected}); refusing to publish an unconfirmed owner"
            ),
        },
    }
}

#[cfg(any(target_os = "linux", test))]
fn mapped_wildcard() -> String {
    format!("0000000000000000{:08X}00000000", 0xffff_u32.to_be())
}

#[cfg(any(target_os = "linux", test))]
fn is_tcp6_wildcard(ip: &str) -> bool {
    ip == "00000000000000000000000000000000"
}

#[cfg(target_os = "linux")]
struct ListenerDiag {
    ifindex: u32,
    v6only: Option<bool>,
}

/// Bound interface and optional IPV6_V6ONLY flag by LISTEN inode for this port.
#[cfg(target_os = "linux")]
fn listener_diag(port: u16, v6: bool) -> Option<HashMap<String, ListenerDiag>> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    #[repr(C)]
    struct SockAddrNl {
        nl_family: u16,
        nl_pad: u16,
        nl_pid: u32,
        nl_groups: u32,
    }
    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }
    unsafe extern "C" {
        fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
        fn socket(domain: i32, ty: i32, protocol: i32) -> i32;
        fn bind(fd: i32, addr: *const SockAddrNl, len: u32) -> i32;
        fn sendto(
            fd: i32,
            buf: *const u8,
            len: usize,
            flags: i32,
            dest: *const SockAddrNl,
            addrlen: u32,
        ) -> isize;
        fn recvfrom(
            fd: i32,
            buf: *mut u8,
            len: usize,
            flags: i32,
            src: *mut SockAddrNl,
            addrlen: *mut u32,
        ) -> isize;
    }
    const AF_NETLINK: i32 = 16;
    const SOCK_RAW: i32 = 3;
    const NETLINK_SOCK_DIAG: i32 = 4;
    const SOCK_DIAG_BY_FAMILY: u16 = 20;
    const NLMSG_DONE: u16 = 3;
    const NLMSG_ERROR: u16 = 2;
    const NLM_F_REQUEST: u16 = 0x1;
    const NLM_F_DUMP: u16 = 0x300;
    const TCP_LISTEN_STATE: u32 = 1 << 10;
    const INET_DIAG_SKV6ONLY_TYPE: u16 = 11;
    unsafe {
        let raw = socket(AF_NETLINK, SOCK_RAW, NETLINK_SOCK_DIAG);
        if raw < 0 {
            return None;
        }
        let fd = OwnedFd::from_raw_fd(raw);
        let addr = SockAddrNl {
            nl_family: AF_NETLINK as u16,
            nl_pad: 0,
            nl_pid: 0,
            nl_groups: 0,
        };
        let addr_len = std::mem::size_of::<SockAddrNl>() as u32;
        if bind(fd.as_raw_fd(), &addr, addr_len) != 0 {
            return None;
        }
        let mut req = [0u8; 72];
        let req_len = req.len() as u32;
        req[0..4].copy_from_slice(&req_len.to_ne_bytes());
        req[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
        req[6..8].copy_from_slice(&(NLM_F_REQUEST | NLM_F_DUMP).to_ne_bytes());
        req[8..12].copy_from_slice(&1u32.to_ne_bytes());
        req[16] = if v6 { 10 } else { 2 }; // AF_INET6 / AF_INET
        req[17] = 6; // IPPROTO_TCP
        req[20..24].copy_from_slice(&TCP_LISTEN_STATE.to_ne_bytes());
        req[24..26].copy_from_slice(&port.to_be_bytes()); // idiag_sport
        let sent = sendto(
            fd.as_raw_fd(),
            req.as_ptr(),
            req.len(),
            0,
            &addr,
            addr_len,
        );
        if sent != req.len() as isize {
            return None;
        }
        let mut map = HashMap::new();
        let mut buf = vec![0u8; 65536];
        let mut done = false;
        let deadline = Instant::now() + Duration::from_millis(100);
        while !done {
            let mut pfd = PollFd {
                fd: fd.as_raw_fd(),
                events: 1, // POLLIN
                revents: 0,
            };
            let remaining = deadline.checked_duration_since(Instant::now())?;
            if poll(&mut pfd, 1, remaining.as_millis() as i32) != 1 || pfd.revents & 1 == 0 {
                return None;
            }
            let mut from = SockAddrNl {
                nl_family: 0,
                nl_pad: 0,
                nl_pid: 0,
                nl_groups: 0,
            };
            let mut from_len = std::mem::size_of::<SockAddrNl>() as u32;
            let n = recvfrom(
                fd.as_raw_fd(),
                buf.as_mut_ptr(),
                buf.len(),
                0x40, // MSG_DONTWAIT: never wait beyond the poll deadline
                &mut from,
                &mut from_len,
            );
            if n <= 0 || from.nl_pid != 0 || from_len != addr_len {
                return None;
            }
            let n = n as usize;
            let mut off = 0usize;
            while off + 16 <= n {
                let len = u32::from_ne_bytes(buf[off..off + 4].try_into().ok()?) as usize;
                let typ = u16::from_ne_bytes(buf[off + 4..off + 6].try_into().ok()?);
                if len < 16 || off + len > n {
                    return None;
                }
                match typ {
                    NLMSG_DONE => done = true,
                    NLMSG_ERROR => {
                        let error = buf[off + 16..off + len].get(..4)?;
                        let err = i32::from_ne_bytes(error.try_into().ok()?);
                        if err != 0 {
                            return None;
                        }
                        done = true;
                    }
                    SOCK_DIAG_BY_FAMILY => {
                        let payload = &buf[off + 16..off + len];
                        if payload.len() >= 72 && payload[4..6] == port.to_be_bytes() {
                            // inet_diag_msg.id.idiag_if follows the two 16-byte addresses.
                            let ifindex = u32::from_ne_bytes(payload[40..44].try_into().ok()?);
                            let inode =
                                u32::from_ne_bytes(payload[68..72].try_into().ok()?);
                            if inode != 0 {
                                let mut attr = 72usize;
                                let mut v6only = None;
                                while attr + 4 <= payload.len() {
                                    let alen = u16::from_ne_bytes(
                                        payload[attr..attr + 2].try_into().ok()?,
                                    ) as usize;
                                    let atype = u16::from_ne_bytes(
                                        payload[attr + 2..attr + 4].try_into().ok()?,
                                    ) & 0x3fff;
                                    if alen < 4 || attr + alen > payload.len() {
                                        break;
                                    }
                                    if atype == INET_DIAG_SKV6ONLY_TYPE && alen >= 5 {
                                        v6only = Some(payload[attr + 4] != 0);
                                    }
                                    attr += (alen + 3) & !3;
                                }
                                map.insert(inode.to_string(), ListenerDiag { ifindex, v6only });
                            }
                        }
                    }
                    _ => {}
                }
                off += (len + 3) & !3;
            }
        }
        Some(map)
    }
}

/// One LISTEN socket row for the port in a `/proc/net/tcp*` dump.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct ListenSocket {
    inode: String,
    v6: bool,
    ip: String,
}

/// All LISTEN sockets for `port` in one `/proc/net/tcp*` dump. The format is fixed:
/// `sl local_address rem_address st ... inode` — local address `IP:PORT` in hex, state `0A` is
/// LISTEN, inode is field 10 (index 9). Pure, so the parser is unit-testable without `/proc`.
#[cfg(any(target_os = "linux", test))]
fn listening_rows(dump: &str, port: u16, v6: bool) -> Vec<ListenSocket> {
    let mut rows = Vec::new();
    for line in dump.lines().skip(1) {
        let mut fields = line.split_whitespace();
        let Some(_sl) = fields.next() else { continue };
        let Some(local) = fields.next() else { continue };
        let Some(_remote) = fields.next() else { continue };
        let Some(state) = fields.next() else { continue };
        if state != "0A" {
            continue;
        }
        let Some((ip, hex_port)) = local.rsplit_once(':') else {
            continue;
        };
        if u16::from_str_radix(hex_port, 16).ok() != Some(port) {
            continue;
        }
        // fields: tx_queue rx_queue tr tm->when retrnsmt uid timeout inode ...
        let Some(inode) = fields.nth(5) else { continue };
        if inode == "0" {
            continue;
        }
        rows.push(ListenSocket {
            inode: inode.to_string(),
            v6,
            ip: ip.to_string(),
        });
    }
    rows
}

/// The pid holding `socket:[inode]`, looking at `candidates` first (this launch's pids) and then at
/// every pid in `/proc` this process may read. `None` when no readable fd links to the inode.
#[cfg(target_os = "linux")]
fn pid_holding_inode(inode: &str, candidates: &[u32]) -> Option<u32> {
    let target = format!("socket:[{inode}]");
    for &pid in candidates {
        if fd_links_to(pid, &target) {
            return Some(pid);
        }
    }
    let rd = std::fs::read_dir("/proc").ok()?;
    for entry in rd.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if candidates.contains(&pid) {
            continue; // already checked, and it did not hold the inode
        }
        if fd_links_to(pid, &target) {
            return Some(pid);
        }
    }
    None
}

/// Whether any fd of `pid` is the socket `target` (`socket:[<inode>]`). Unreadable `/proc/<pid>/fd`
/// (another user's process, hidepid) answers false: the association cannot be made, which the
/// caller records as unproven rather than guessing.
#[cfg(target_os = "linux")]
fn fd_links_to(pid: u32, target: &str) -> bool {
    let Ok(rd) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    for entry in rd.flatten() {
        if let Ok(link) = std::fs::read_link(entry.path()) {
            if link.to_string_lossy() == target {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_acquires_never_receive_the_same_candidate() {
        let registry = std::sync::Arc::new(PortRegistry::new());
        let mut handles = Vec::new();
        for i in 0..8 {
            let registry = registry.clone();
            handles.push(tokio::spawn(async move {
                registry.acquire(&format!("inst{i}")).await.unwrap()
            }));
        }
        let mut reservations = Vec::new();
        for h in handles {
            reservations.push(h.await.unwrap());
        }
        let mut ports: Vec<u16> = reservations.iter().map(|r| r.port()).collect();
        ports.sort_unstable();
        ports.dedup();
        assert_eq!(
            ports.len(),
            8,
            "two racing starts received one candidate: {ports:?}"
        );
        assert_eq!(registry.len(), 8);

        // Releasing one reservation frees exactly that port; a stale (already released) handle to
        // it cannot free a later reservation that re-acquired the same number.
        let first = reservations[0].clone();
        registry.release(&first);
        assert!(!registry.is_reserved(first.port()));
        registry.release(&first); // idempotent: no panic, nothing else released
        assert_eq!(registry.len(), 7);
    }

    #[tokio::test]
    async fn a_reservation_released_on_failure_is_handed_out_again() {
        let registry = PortRegistry::new();
        let r = registry.acquire("coder").await.unwrap();
        let port = r.port();
        assert!(registry.is_reserved(port));
        registry.release(&r);
        assert!(!registry.is_reserved(port));
        assert!(registry.is_empty());
        // The released candidate may be picked again by the kernel; what matters is that the
        // registry no longer blocks it and a new reservation is a distinct hold.
        let again = registry.acquire("coder").await.unwrap();
        assert!(registry.is_reserved(again.port()));
        registry.release(&again);
        assert!(registry.is_empty());
    }

    #[cfg(any(target_os = "linux", test))]
    #[test]
    fn the_proc_net_tcp_parser_finds_all_listen_entries_for_the_port() {
        // Two dumps concatenated in shape (tcp then tcp6 header): inode is field 10, state 0A is LISTEN.
        let dump = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 424242 1 0000000000000000 100 0 0 10 0\n\
   1: 0100007F:9C40 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 777 1 0000000000000000 100 0 0 10 0\n\
   2: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 5150 1 0000000000000000 100 0 0 10 0\n";
        // 0x1F90 = 8080 (LISTEN, inode 424242); 0x9C40 = 40000 is an ESTABLISHED row to skip;
        // 0x0BB8 = 3000 LISTEN on the wildcard address.
        let rows = listening_rows(dump, 8080, false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].inode, "424242");
        assert!(!rows[0].v6);
        let wildcard = listening_rows(dump, 3000, false);
        assert_eq!(wildcard.len(), 1);
        assert_eq!(wildcard[0].inode, "5150");
        assert_eq!(listening_rows(dump, 40000, false).len(), 0);
        assert_eq!(listening_rows(dump, 12345, false).len(), 0);
        let two = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 00000000000000000000000000000000:A7D8 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 100 1 0000000000000000 100 0 0 10 0\n\
   1: 00000000000000000000000000000000:A7D8 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 200 1 0000000000000000 100 0 0 10 0\n";
        let rows: Vec<String> = listening_rows(two, 0xA7D8, true)
            .into_iter()
            .map(|r| r.inode)
            .collect();
        assert_eq!(rows, vec!["100".to_string(), "200".to_string()]);
    }

    #[cfg(any(target_os = "linux", test))]
    #[test]
    fn linux_candidates_ignore_irrelevant_and_lower_priority_listeners() {
        fn row(inode: &str, v6: bool, ip: &str) -> ListenSocket {
            ListenSocket {
                inode: inode.to_string(),
                v6,
                ip: ip.to_string(),
            }
        }
        fn inodes<'a>(rows: &'a [&'a ListenSocket]) -> Vec<&'a str> {
            rows.iter().map(|r| r.inode.as_str()).collect()
        }
        let v4_exact = row("v4exact", false, &proc_loopback(false));
        let v4_wild = row("v4wild", false, "00000000");
        let v6_loop = row("v6loop", true, "00000000000000000000000001000000");
        let v6_wild = row("v6wild", true, "00000000000000000000000000000000");
        let v6_only = row("v6only", true, "00000000000000000000000000000000");
        let mapped_exact = row("mappedexact", true, &proc_loopback(true));
        let mapped_wild = row("mappedwild", true, &mapped_wildcard());
        let diag = HashMap::from([
            ("v6wild".to_string(), false),
            ("v6only".to_string(), true),
        ]);

        // Exact IPv4 loopback outranks every wildcard and ignores ::1.
        let rows = [
            v4_exact.clone(),
            v4_wild.clone(),
            v6_loop.clone(),
            v6_wild.clone(),
            mapped_exact.clone(),
        ];
        let selected = select_linux_candidates(&rows, Some(&diag));
        assert_eq!(inodes(&selected.known), vec!["v4exact"]);
        assert!(selected.unknown.is_empty());

        // Mapped exact outranks IPv4 wildcard; IPv4 wildcard outranks dual-stack [::].
        let rows = [v4_wild.clone(), v6_loop.clone(), mapped_exact.clone(), v6_wild.clone()];
        let selected = select_linux_candidates(&rows, Some(&diag));
        assert_eq!(inodes(&selected.known), vec!["mappedexact"]);
        let rows = [v4_wild.clone(), v6_loop.clone(), v6_wild.clone()];
        let selected = select_linux_candidates(&rows, Some(&diag));
        assert_eq!(inodes(&selected.known), vec!["v4wild"]);

        // v6only wildcard and ::1 are irrelevant; dual-stack wildcard and mapped wildcard share
        // the lowest tier and are both kept so distinct pids still reject as ambiguous.
        let rows = [v6_loop.clone(), v6_wild.clone(), v6_only.clone(), mapped_wild.clone()];
        let selected = select_linux_candidates(&rows, Some(&diag));
        assert_eq!(inodes(&selected.known), vec!["v6wild", "mappedwild"]);
        assert!(selected.unknown.is_empty());

        // Without IPV6_V6ONLY diagnostics only wildcard rows are unknown; an exact IPv4 listener
        // still wins deterministically and drops the unknown lower-tier wildcard.
        let rows = [v6_loop.clone(), v6_wild.clone(), v6_only.clone()];
        let selected = select_linux_candidates(&rows, None);
        assert!(selected.known.is_empty());
        assert_eq!(inodes(&selected.unknown), vec!["v6wild", "v6only"]);
        let rows = [v4_exact.clone(), v6_wild.clone()];
        let selected = select_linux_candidates(&rows, None);
        assert_eq!(inodes(&selected.known), vec!["v4exact"]);
        assert!(selected.unknown.is_empty());

        // Only IPv6-only rows at known flags leave no IPv4 candidate.
        let rows = [v6_loop, v6_only];
        let selected = select_linux_candidates(&rows, Some(&diag));
        assert!(selected.known.is_empty() && selected.unknown.is_empty());
    }

    #[test]
    fn only_an_exact_claimed_pid_is_owned() {
        let claimed = [10u32, 11, 12];
        assert!(PortOwnership::Owned { pid: 11 }.is_owned());
        assert!(!PortOwnership::Foreign { pid: Some(10) }.is_owned());
        assert!(!PortOwnership::Unproven { reason: "x".into() }.is_owned());
        // The description names the port and the claimed set either way (the failure sentence).
        let foreign = PortOwnership::Foreign { pid: Some(99) }.describe(8080, &claimed);
        assert!(
            foreign.contains("8080") && foreign.contains("99") && foreign.contains("10, 11, 12"),
            "{foreign}"
        );
        let unproven = PortOwnership::Unproven {
            reason: "no fd".into(),
        }
        .describe(8080, &claimed);
        assert!(
            unproven.contains("cannot be proven") && unproven.contains("no fd"),
            "{unproven}"
        );
    }
}
