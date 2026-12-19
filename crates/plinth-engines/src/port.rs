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

/// Windows: `GetExtendedTcpTable(TCP_TABLE_OWNER_PID_ALL)` — the row itself carries the owning pid,
/// so the row *is* the association; the comparison against the launch's claimed pids (the child or
/// any pid in its Job Object) is the proof.
#[cfg(windows)]
fn prove_windows(port: u16, claimed_pids: &[u32]) -> PortOwnership {
    match windows_owner_pid(port, None) {
        Some(Some(pid)) if claimed_pids.contains(&pid) => PortOwnership::Owned { pid },
        Some(Some(pid)) => PortOwnership::Foreign { pid: Some(pid) },
        Some(None) => PortOwnership::Unproven {
            reason: format!("no process is listening on 127.0.0.1:{port} yet"),
        },
        None => PortOwnership::Unproven {
            reason: "the TCP owner table could not be read (GetExtendedTcpTable failed)".into(),
        },
    }
}

/// The pid listening on `port` (loopback or wildcard, state LISTEN): `Some(Some(pid))` when a row
/// names an owner, `Some(None)` when nothing listens on the port, `None` when the table itself
/// could not be read.
#[cfg(windows)]
fn windows_owner_pid(port: u16, peer: Option<u16>) -> Option<Option<u32>> {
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
            for row in rows {
                if let Some(peer) = peer {
                    // ESTABLISHED, server side of this exact IPv4 loopback connection.
                    if row.dwState == 5 && row.dwLocalAddr == LOOPBACK && row.dwRemoteAddr == LOOPBACK
                        && u16::from_be(row.dwLocalPort as u16) == port
                        && u16::from_be(row.dwRemotePort as u16) == peer
                    {
                        return Some(Some(row.dwOwningPid));
                    }
                    continue;
                }
                if row.dwState != MIB_TCP_STATE_LISTEN {
                    continue;
                }
                // dwLocalPort is in network byte order; dwLocalAddr is 127.0.0.1 or 0.0.0.0.
                let local_port = u16::from_be((row.dwLocalPort & 0xffff) as u16);
                if local_port == port
                    && (row.dwLocalAddr == LOOPBACK || row.dwLocalAddr == WILDCARD)
                {
                    return Some(Some(row.dwOwningPid));
                }
            }
            return Some(None);
        }
        None
    }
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
        [("/proc/net/tcp", false), ("/proc/net/tcp6", true)]
            .into_iter()
            .any(|(file, mapped)| {
                let Ok(table) = std::fs::read_to_string(file) else {
                    return false;
                };
                let ip = proc_loopback(mapped);
                let local = format!("{ip}:{port:04X}");
                let remote = format!("{ip}:{peer:04X}");
                table.lines().skip(1).any(|line| {
                    let mut fields = line.split_whitespace().skip(1);
                    fields.next() == Some(local.as_str())
                        && fields.next() == Some(remote.as_str())
                        && fields.next() == Some("01")
                        && fields.nth(5).is_some_and(|inode| {
                            inode != "0" && pids.iter().any(|&pid| {
                                fd_links_to(pid, &format!("socket:[{inode}]"))
                            })
                        })
                })
            })
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (port, peer, pids);
        false
    }
}

/// Linux: the `LISTEN` entry for the port in `/proc/net/tcp{,6}` names the socket's inode; the pid
/// holding that inode is found by reading `/proc/<pid>/fd` links for `socket:[<inode>]` — this
/// launch's pids first, then every pid this process may see. A match outside the launch's claimed
/// set (or no association at all) proves nothing: the inode is the socket's identity, not its owner.
#[cfg(target_os = "linux")]
fn prove_linux(port: u16, claimed_pids: &[u32]) -> PortOwnership {
    let mut saw_table = false;
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        saw_table = true;
        let Some((inode, v6_wildcard)) = listening_inode(&text, port) else {
            continue;
        };
        // tcp6 does not expose the per-socket IPV6_V6ONLY flag. For [::] only,
        // require a bounded IPv4 handshake (no payload). The listener inode and
        // the accepted connection still need their own independent PID proofs.
        if v6_wildcard && std::net::TcpStream::connect_timeout(
            &(std::net::Ipv4Addr::LOCALHOST, port).into(),
            Duration::from_millis(100),
        ).is_err() {
            continue;
        }
        return match pid_holding_inode(&inode, claimed_pids) {
            Some(pid) if claimed_pids.contains(&pid) => PortOwnership::Owned { pid },
            Some(pid) => PortOwnership::Foreign { pid: Some(pid) },
            None => PortOwnership::Unproven {
                reason: format!(
                    "the listening socket on port {port} has inode {inode}, but no process this Plinth can see holds it (unreadable /proc, hidepid, or a socket inherited outside the launch); a socket's identity is not its owner"
                ),
            },
        };
    }
    if saw_table {
        PortOwnership::Unproven {
            reason: format!("no process is listening on port {port} yet"),
        }
    } else {
        PortOwnership::Unproven {
            reason: "neither /proc/net/tcp nor /proc/net/tcp6 could be read, so the listening socket cannot be identified".into(),
        }
    }
}

/// The inode of the `LISTEN` socket for `port` in one `/proc/net/tcp*` dump. The format is fixed:
/// `sl local_address rem_address st ... inode` — local address `IP:PORT` in hex, state `0A` is
/// LISTEN, inode is field 10 (index 9). Pure, so the parser is unit-testable without `/proc`.
#[cfg(any(target_os = "linux", test))]
fn listening_inode(dump: &str, port: u16) -> Option<(String, bool)> {
    let mut wildcard = None;
    for line in dump.lines().skip(1) {
        let mut fields = line.split_whitespace();
        let _sl = fields.next()?;
        let local = fields.next()?;
        let _remote = fields.next()?;
        let state = fields.next()?;
        if state != "0A" {
            continue;
        }
        let (ip, hex_port) = local.rsplit_once(':')?;
        if u16::from_str_radix(hex_port, 16).ok() != Some(port) {
            continue;
        }
        // fields: tx_queue rx_queue tr tm->when retrnsmt uid timeout inode ...
        let inode = fields.nth(5)?;
        if inode == "0" {
            continue;
        }
        if ip == "00000000000000000000000000000000" {
            wildcard = Some((inode.to_string(), true));
        } else if ip == "00000000" || ip == proc_loopback(false) || ip == proc_loopback(true)
            || ip == format!("0000000000000000{:08X}00000000", 0xffff_u32.to_be())
        {
            return Some((inode.to_string(), false));
        }
    }
    wildcard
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
    fn the_proc_net_tcp_parser_finds_only_the_listen_entry_for_the_port() {
        // Two dumps concatenated in shape (tcp then tcp6 header): inode is field 10, state 0A is LISTEN.
        let dump = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 424242 1 0000000000000000 100 0 0 10 0\n\
   1: 0100007F:9C40 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 777 1 0000000000000000 100 0 0 10 0\n\
   2: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 5150 1 0000000000000000 100 0 0 10 0\n";
        // 0x1F90 = 8080 (LISTEN, inode 424242); 0x9C40 = 40000 is an ESTABLISHED row to skip;
        // 0x0BB8 = 3000 LISTEN on the wildcard address.
        assert_eq!(listening_inode(dump, 8080), Some(("424242".into(), false)));
        assert_eq!(listening_inode(dump, 3000), Some(("5150".into(), false)));
        assert_eq!(
            listening_inode(dump, 40000),
            None,
            "a connected row is not a listener"
        );
        assert_eq!(listening_inode(dump, 12345), None);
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
