//! Optional reverse DNS for client addresses (`--proxy-resolve-hostnames`).
//!
//! When a client sends no `X-AIEyes-Hostname`, the proxy can ask the host's
//! own resolver (`/etc/hosts`, then whatever DNS `/etc/nsswitch.conf` names)
//! for the name of its address. This is a lookup, not a guess: an address
//! with no PTR record or hosts entry stays without a name.
//!
//! Never on a request's path: a lookup runs on a blocking thread in the
//! background, at most one per address at a time, bounded by
//! [`LOOKUP_TIMEOUT`], and its answer — a name or none — is cached for
//! [`FOUND_TTL`] / [`MISSING_TTL`]. In an air-gapped network without a
//! resolver, each address costs one failed lookup per [`MISSING_TTL`].

use super::sessions::Sessions;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Longest a lookup may take before it counts as no answer.
pub const LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a found name is trusted before it is looked up again.
pub const FOUND_TTL: Duration = Duration::from_secs(10 * 60);
/// How long "no name" is remembered before the address is tried again.
pub const MISSING_TTL: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy)]
enum State {
    Pending,
    Done(Instant, bool),
}

/// Reverse lookups, shared by every proxy listener.
pub struct Resolver {
    sessions: Arc<Sessions>,
    state: Mutex<HashMap<IpAddr, State>>,
    lookup: fn(IpAddr) -> Option<String>,
}

impl Resolver {
    pub fn new(sessions: Arc<Sessions>) -> Arc<Self> {
        Self::with_lookup(sessions, reverse_lookup)
    }

    fn with_lookup(sessions: Arc<Sessions>, lookup: fn(IpAddr) -> Option<String>) -> Arc<Self> {
        Arc::new(Self {
            sessions,
            state: Mutex::new(HashMap::new()),
            lookup,
        })
    }

    /// Starts a lookup of `ip` in the background, unless one is running or
    /// a recent answer is cached. Returns at once.
    pub fn want(self: &Arc<Self>, ip: &str) {
        let Ok(addr) = ip.parse::<IpAddr>() else {
            return;
        };
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            match state.get(&addr) {
                Some(State::Pending) => return,
                Some(State::Done(at, found)) => {
                    let ttl = if *found { FOUND_TTL } else { MISSING_TTL };
                    if at.elapsed() < ttl {
                        return;
                    }
                }
                None => {}
            }
            state.insert(addr, State::Pending);
        }
        let this = self.clone();
        let ip = ip.to_string();
        tokio::spawn(async move {
            let lookup = this.lookup;
            let name = tokio::time::timeout(
                LOOKUP_TIMEOUT,
                tokio::task::spawn_blocking(move || lookup(addr)),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();
            this.sessions.set_resolved_hostname(&ip, name.clone());
            this.state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(addr, State::Done(Instant::now(), name.is_some()));
        });
    }
}

/// The name the system resolver gives `ip`, or `None`. `NI_NAMEREQD`: an
/// address without a name is an error, not its own text.
#[cfg(unix)]
fn reverse_lookup(ip: IpAddr) -> Option<String> {
    use std::ffi::CStr;
    let mut host = [0 as libc::c_char; libc::NI_MAXHOST as usize];
    // SAFETY: each sockaddr is fully initialised for its family and passed
    // with its own size; `host` is a buffer of the length given.
    let rc = unsafe {
        match ip {
            IpAddr::V4(v4) => {
                let mut sa: libc::sockaddr_in = std::mem::zeroed();
                sa.sin_family = libc::AF_INET as libc::sa_family_t;
                sa.sin_addr.s_addr = u32::from_ne_bytes(v4.octets());
                libc::getnameinfo(
                    &sa as *const _ as *const libc::sockaddr,
                    std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                    host.as_mut_ptr(),
                    host.len() as libc::socklen_t,
                    std::ptr::null_mut(),
                    0,
                    libc::NI_NAMEREQD,
                )
            }
            IpAddr::V6(v6) => {
                let mut sa: libc::sockaddr_in6 = std::mem::zeroed();
                sa.sin6_family = libc::AF_INET6 as libc::sa_family_t;
                sa.sin6_addr.s6_addr = v6.octets();
                libc::getnameinfo(
                    &sa as *const _ as *const libc::sockaddr,
                    std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                    host.as_mut_ptr(),
                    host.len() as libc::socklen_t,
                    std::ptr::null_mut(),
                    0,
                    libc::NI_NAMEREQD,
                )
            }
        }
    };
    if rc != 0 {
        return None;
    }
    // SAFETY: getnameinfo NUL-terminates `host` on success.
    let name = unsafe { CStr::from_ptr(host.as_ptr()) }
        .to_string_lossy()
        .trim_end_matches('.')
        .to_string();
    (!name.is_empty()).then_some(name)
}

#[cfg(not(unix))]
fn reverse_lookup(_ip: IpAddr) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::sessions::{ClientInfo, ClientKey, Config};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CALLS: AtomicUsize = AtomicUsize::new(0);

    fn fake(ip: IpAddr) -> Option<String> {
        CALLS.fetch_add(1, Ordering::SeqCst);
        (ip.to_string() == "10.0.0.7").then(|| "ws-07.lab".to_string())
    }

    #[test]
    fn loopback_resolves_through_the_system_resolver() {
        // /etc/hosts names 127.0.0.1 on every Linux and macOS host.
        assert!(reverse_lookup("127.0.0.1".parse().unwrap()).is_some());
    }

    #[tokio::test]
    async fn a_name_is_looked_up_once_in_the_background_and_reported() {
        let sessions = Arc::new(Sessions::new(Config::default()));
        sessions.begin(&ClientKey::ip("10.0.0.7"), &ClientInfo::default(), "u", "m");
        sessions.begin(&ClientKey::ip("10.0.0.8"), &ClientInfo::default(), "u", "m");
        let resolver = Resolver::with_lookup(sessions.clone(), fake);
        let before = CALLS.load(Ordering::SeqCst);
        for _ in 0..3 {
            resolver.want("10.0.0.7");
            resolver.want("10.0.0.8");
        }
        resolver.want("not an address");
        for _ in 0..100 {
            let r = sessions.report();
            if r.clients.iter().any(|c| c.resolved_hostname.is_some()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let r = sessions.report();
        let named = r
            .clients
            .iter()
            .find(|c| c.client_ip == "10.0.0.7")
            .unwrap();
        assert_eq!(named.resolved_hostname.as_deref(), Some("ws-07.lab"));
        let unnamed = r
            .clients
            .iter()
            .find(|c| c.client_ip == "10.0.0.8")
            .unwrap();
        assert_eq!(unnamed.resolved_hostname, None, "no name is never invented");
        assert_eq!(
            CALLS.load(Ordering::SeqCst) - before,
            2,
            "one lookup per address"
        );
    }
}
