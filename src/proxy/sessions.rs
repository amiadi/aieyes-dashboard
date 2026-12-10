//! Who is using the engines behind the proxy, and how hard.
//!
//! A **session** is one client: a source IP, and — when the client names
//! itself with the `X-AIEyes-Agent-Id` header — one agent on that address.
//! The engines' APIs have no notion of a session, so the proxy defines one:
//! every request with the same [`ClientKey`] within [`Config::expire_after`]
//! of the last belongs to it. A client that sends no agent header is one
//! session per address, exactly as before agents were known. A session is
//! **active** while it has a request in flight or sent one within
//! [`Config::idle_after`]; it is dropped once idle for `expire_after`.
//!
//! Generated tokens are counted twice over: live, as the stream passes, so a
//! session's tokens per second move while it generates; and exactly, from the
//! usage figures the engine reports at the end, which correct the live count.
//! A request whose engine reported no usage keeps the live count and marks the
//! session's figures as estimated.

use serde::Serialize;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The window over which tokens per second are measured.
pub const RATE_WINDOW: Duration = Duration::from_secs(10);

/// Most distinct agents remembered per client address. Requests from further
/// agents on that address are counted on its unnamed session, so a client
/// that invents a new id per request cannot grow the table without bound.
pub const MAX_AGENTS_PER_IP: usize = 256;

/// What a session is keyed by: the client's address and, when it sent one,
/// the agent id it named itself with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClientKey {
    pub ip: String,
    pub agent_id: Option<String>,
}

impl ClientKey {
    /// A client known only by its address.
    pub fn ip(ip: impl Into<String>) -> Self {
        Self {
            ip: ip.into(),
            agent_id: None,
        }
    }
}

/// What a client says about itself, beyond its key. Self-reported labels,
/// shown as sent and never guessed: absent stays absent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientInfo {
    /// The agent that started this one, when it is a sub-agent.
    pub parent_agent_id: Option<String>,
    pub hostname: Option<String>,
    pub os: Option<String>,
    /// The client program, from its `User-Agent` or its own headers.
    pub client: Option<String>,
}

/// Session timing, from the command line.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// A session with nothing in flight for this long is idle.
    pub idle_after: Duration,
    /// An idle session is forgotten after this long.
    pub expire_after: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            idle_after: Duration::from_secs(60),
            expire_after: Duration::from_secs(30 * 60),
        }
    }
}

/// Tokens counted per whole second, for the last [`RATE_WINDOW`].
#[derive(Default, Debug)]
struct Rate {
    buckets: VecDeque<(u64, u64)>,
}

impl Rate {
    fn add(&mut self, second: u64, tokens: u64) {
        match self.buckets.back_mut() {
            Some((s, t)) if *s == second => *t += tokens,
            _ => self.buckets.push_back((second, tokens)),
        }
        self.trim(second);
    }

    fn trim(&mut self, now_second: u64) {
        let window = RATE_WINDOW.as_secs();
        while matches!(self.buckets.front(), Some((s, _)) if s + window <= now_second) {
            self.buckets.pop_front();
        }
    }

    fn per_second(&mut self, now_second: u64) -> f64 {
        self.trim(now_second);
        let total: u64 = self.buckets.iter().map(|(_, t)| t).sum();
        total as f64 / RATE_WINDOW.as_secs_f64()
    }
}

#[derive(Default, Debug)]
struct Usage {
    in_flight: u32,
    requests: u64,
    errors: u64,
    prompt_tokens: u64,
    completion_tokens: u64,
    rate: Rate,
    ttft_ms_sum: f64,
    ttft_count: u64,
    estimated: bool,
}

#[derive(Debug)]
struct Session {
    info: ClientInfo,
    first_seen_ms: u64,
    last_seen: Instant,
    last_seen_ms: u64,
    /// Keyed by (upstream, model).
    models: BTreeMap<(String, String), Usage>,
}

/// One model a session used, on one upstream engine.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ModelReport {
    pub model: String,
    /// The engine URL the proxy forwarded to.
    pub upstream: String,
    pub in_flight: u32,
    pub requests: u64,
    pub errors: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// Generated tokens per second over the last [`RATE_WINDOW`].
    pub tokens_per_s: f64,
    pub mean_ttft_ms: Option<f64>,
}

/// One client on the metrics contract.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SessionReport {
    pub client_ip: String,
    /// The `X-AIEyes-Agent-Id` the client sent; null for a plain client.
    pub agent_id: Option<String>,
    /// The `X-AIEyes-Parent-Agent-Id` it sent: set on a sub-agent.
    pub parent_agent_id: Option<String>,
    /// The `X-AIEyes-Hostname` it sent; null when it sent none.
    pub hostname: Option<String>,
    /// The `X-AIEyes-OS` it sent; null when it sent none.
    pub os: Option<String>,
    /// The client program, e.g. `VS Code (Copilot Chat 0.44.0)` or the first
    /// token of an unknown `User-Agent`; null when it sent none.
    pub client: Option<String>,
    /// The name reverse DNS gives `client_ip`, with
    /// `--proxy-resolve-hostnames`; null when off or when it has none.
    pub resolved_hostname: Option<String>,
    pub active: bool,
    pub in_flight: u32,
    pub requests: u64,
    pub errors: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub tokens_per_s: f64,
    pub mean_ttft_ms: Option<f64>,
    pub first_seen_ms: u64,
    pub last_seen_ms: u64,
    /// Some token figure was counted from the stream rather than reported by
    /// the engine.
    pub estimated: bool,
    pub models: Vec<ModelReport>,
}

/// The listeners the proxy runs.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProxyRoute {
    pub listen: String,
    pub upstream: String,
}

/// The `sessions` field of the metrics contract.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SessionsReport {
    pub proxies: Vec<ProxyRoute>,
    pub rate_window_s: u64,
    pub idle_after_s: u64,
    /// Heaviest first: most requests in flight, then most tokens per second.
    pub clients: Vec<SessionReport>,
}

/// Every session the proxy has seen and not yet forgotten.
pub struct Sessions {
    config: Config,
    routes: Mutex<Vec<ProxyRoute>>,
    inner: Mutex<HashMap<ClientKey, Session>>,
    /// Reverse DNS answers by client address (see `rdns`).
    resolved: Mutex<HashMap<String, String>>,
    start: Instant,
}

/// What the engine said a request used, once it finished.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FinalUsage {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
}

impl Sessions {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            routes: Mutex::new(Vec::new()),
            inner: Mutex::new(HashMap::new()),
            resolved: Mutex::new(HashMap::new()),
            start: Instant::now(),
        }
    }

    /// Records what reverse DNS said about `ip`: a name, or none.
    pub fn set_resolved_hostname(&self, ip: &str, name: Option<String>) {
        let mut resolved = lock(&self.resolved);
        match name {
            Some(name) => resolved.insert(ip.to_string(), name),
            None => resolved.remove(ip),
        };
    }

    pub fn add_route(&self, route: ProxyRoute) {
        lock(&self.routes).push(route);
    }

    fn second(&self, at: Instant) -> u64 {
        at.duration_since(self.start).as_secs()
    }

    fn with_usage<R>(
        &self,
        client: &ClientKey,
        upstream: &str,
        model: &str,
        f: impl FnOnce(&mut Usage, u64) -> R,
    ) -> R {
        let now = Instant::now();
        let second = self.second(now);
        let mut inner = lock(&self.inner);
        let session = inner.entry(client.clone()).or_insert_with(|| Session {
            info: ClientInfo::default(),
            first_seen_ms: unix_ms(),
            last_seen: now,
            last_seen_ms: unix_ms(),
            models: BTreeMap::new(),
        });
        session.last_seen = now;
        session.last_seen_ms = unix_ms();
        let usage = session
            .models
            .entry((upstream.to_string(), model.to_string()))
            .or_default();
        f(usage, second)
    }

    /// A request started. Returns the key it is counted under — `client`,
    /// or the address alone once that address has [`MAX_AGENTS_PER_IP`]
    /// other agents — which the rest of the request's calls must use.
    pub fn begin(
        &self,
        client: &ClientKey,
        info: &ClientInfo,
        upstream: &str,
        model: &str,
    ) -> ClientKey {
        let mut key = client.clone();
        let mut info = info.clone();
        if key.agent_id.is_some() {
            let inner = lock(&self.inner);
            if !inner.contains_key(&key) {
                let agents = inner
                    .keys()
                    .filter(|k| k.ip == key.ip && k.agent_id.is_some())
                    .count();
                if agents >= MAX_AGENTS_PER_IP {
                    key.agent_id = None;
                    info.parent_agent_id = None;
                }
            }
        }
        self.with_session(&key, |session| {
            let known = &mut session.info;
            if key.agent_id.is_some() {
                known.parent_agent_id = info.parent_agent_id.clone();
            }
            if info.hostname.is_some() {
                known.hostname = info.hostname.clone();
            }
            if info.os.is_some() {
                known.os = info.os.clone();
            }
            if info.client.is_some() {
                known.client = info.client.clone();
            }
        });
        self.with_usage(&key, upstream, model, |u, _| {
            u.in_flight += 1;
            u.requests += 1;
        });
        key
    }

    fn with_session(&self, client: &ClientKey, f: impl FnOnce(&mut Session)) {
        let now = Instant::now();
        let mut inner = lock(&self.inner);
        let session = inner.entry(client.clone()).or_insert_with(|| Session {
            info: ClientInfo::default(),
            first_seen_ms: unix_ms(),
            last_seen: now,
            last_seen_ms: unix_ms(),
            models: BTreeMap::new(),
        });
        f(session);
    }

    /// The first generated content arrived, `ttft` after the request began.
    pub fn first_token(&self, client: &ClientKey, upstream: &str, model: &str, ttft: Duration) {
        self.with_usage(client, upstream, model, |u, _| {
            u.ttft_ms_sum += ttft.as_secs_f64() * 1000.0;
            u.ttft_count += 1;
        });
    }

    /// `tokens` more were generated, as counted from the stream.
    pub fn generated(&self, client: &ClientKey, upstream: &str, model: &str, tokens: u64) {
        self.with_usage(client, upstream, model, |u, second| {
            u.completion_tokens += tokens;
            u.rate.add(second, tokens);
        });
    }

    /// The request ended. `counted` is what [`Sessions::generated`] was told
    /// for it; `usage` is what the engine reported, if anything.
    pub fn end(
        &self,
        client: &ClientKey,
        upstream: &str,
        model: &str,
        counted: u64,
        usage: FinalUsage,
        failed: bool,
    ) {
        self.with_usage(client, upstream, model, |u, second| {
            u.in_flight = u.in_flight.saturating_sub(1);
            if failed {
                u.errors += 1;
            }
            u.prompt_tokens += usage.prompt_tokens.unwrap_or(0);
            match usage.completion_tokens {
                Some(exact) if exact >= counted => {
                    u.completion_tokens += exact - counted;
                    u.rate.add(second, exact - counted);
                }
                Some(exact) => u.completion_tokens -= counted - exact,
                None if counted > 0 => u.estimated = true,
                None => {}
            }
        });
    }

    /// Every remembered session, heaviest first. Forgets expired ones.
    pub fn report(&self) -> SessionsReport {
        let now = Instant::now();
        let second = self.second(now);
        let resolved = lock(&self.resolved).clone();
        let mut inner = lock(&self.inner);
        inner.retain(|_, s| {
            let busy = s.models.values().any(|u| u.in_flight > 0);
            busy || now.duration_since(s.last_seen) < self.config.expire_after
        });

        let mut clients: Vec<SessionReport> = inner
            .iter_mut()
            .map(|(key, s)| {
                let models: Vec<ModelReport> = s
                    .models
                    .iter_mut()
                    .map(|((upstream, model), u)| ModelReport {
                        model: model.clone(),
                        upstream: upstream.clone(),
                        in_flight: u.in_flight,
                        requests: u.requests,
                        errors: u.errors,
                        prompt_tokens: u.prompt_tokens,
                        completion_tokens: u.completion_tokens,
                        tokens_per_s: u.rate.per_second(second),
                        mean_ttft_ms: (u.ttft_count > 0)
                            .then(|| u.ttft_ms_sum / u.ttft_count as f64),
                    })
                    .collect();
                let ttft_count: u64 = s.models.values().map(|u| u.ttft_count).sum();
                let ttft_sum: f64 = s.models.values().map(|u| u.ttft_ms_sum).sum();
                let in_flight = models.iter().map(|m| m.in_flight).sum();
                SessionReport {
                    client_ip: key.ip.clone(),
                    agent_id: key.agent_id.clone(),
                    parent_agent_id: s.info.parent_agent_id.clone(),
                    hostname: s.info.hostname.clone(),
                    os: s.info.os.clone(),
                    client: s.info.client.clone(),
                    resolved_hostname: resolved.get(&key.ip).cloned(),
                    active: in_flight > 0
                        || now.duration_since(s.last_seen) < self.config.idle_after,
                    in_flight,
                    requests: models.iter().map(|m| m.requests).sum(),
                    errors: models.iter().map(|m| m.errors).sum(),
                    prompt_tokens: models.iter().map(|m| m.prompt_tokens).sum(),
                    completion_tokens: models.iter().map(|m| m.completion_tokens).sum(),
                    tokens_per_s: models.iter().map(|m| m.tokens_per_s).sum(),
                    mean_ttft_ms: (ttft_count > 0).then(|| ttft_sum / ttft_count as f64),
                    first_seen_ms: s.first_seen_ms,
                    last_seen_ms: s.last_seen_ms,
                    estimated: s.models.values().any(|u| u.estimated),
                    models,
                }
            })
            .collect();
        clients.sort_by(|a, b| {
            b.in_flight
                .cmp(&a.in_flight)
                .then(b.tokens_per_s.total_cmp(&a.tokens_per_s))
                .then(b.completion_tokens.cmp(&a.completion_tokens))
                .then(a.client_ip.cmp(&b.client_ip))
                .then(a.agent_id.cmp(&b.agent_id))
        });

        SessionsReport {
            proxies: lock(&self.routes).clone(),
            rate_window_s: RATE_WINDOW.as_secs(),
            idle_after_s: self.config.idle_after.as_secs(),
            clients,
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UP: &str = "http://127.0.0.1:11434";

    fn k(ip: &str) -> ClientKey {
        ClientKey::ip(ip)
    }

    #[test]
    fn a_session_counts_requests_tokens_and_in_flight_per_model() {
        let s = Sessions::new(Config::default());
        s.begin(&k("10.0.0.9"), &ClientInfo::default(), UP, "llama3");
        s.first_token(&k("10.0.0.9"), UP, "llama3", Duration::from_millis(120));
        s.generated(&k("10.0.0.9"), UP, "llama3", 5);

        let r = s.report();
        let c = &r.clients[0];
        assert_eq!(c.client_ip, "10.0.0.9");
        assert!(c.active);
        assert_eq!(c.in_flight, 1);
        assert_eq!(c.completion_tokens, 5);
        assert_eq!(c.tokens_per_s, 5.0 / RATE_WINDOW.as_secs_f64());
        assert_eq!(c.mean_ttft_ms, Some(120.0));

        s.end(
            &k("10.0.0.9"),
            UP,
            "llama3",
            5,
            FinalUsage {
                prompt_tokens: Some(30),
                completion_tokens: Some(8),
            },
            false,
        );
        let c = &s.report().clients[0];
        assert_eq!(c.in_flight, 0);
        assert_eq!(c.prompt_tokens, 30);
        assert_eq!(
            c.completion_tokens, 8,
            "the exact figure corrects the count"
        );
        assert!(!c.estimated);
        assert_eq!(c.models[0].model, "llama3");
        assert_eq!(c.models[0].upstream, UP);
    }

    #[test]
    fn an_exact_figure_below_the_count_lowers_it() {
        let s = Sessions::new(Config::default());
        s.begin(&k("a"), &ClientInfo::default(), UP, "m");
        s.generated(&k("a"), UP, "m", 10);
        let usage = FinalUsage {
            prompt_tokens: None,
            completion_tokens: Some(7),
        };
        s.end(&k("a"), UP, "m", 10, usage, false);
        assert_eq!(s.report().clients[0].completion_tokens, 7);
    }

    #[test]
    fn a_count_without_a_reported_figure_is_estimated() {
        let s = Sessions::new(Config::default());
        s.begin(&k("a"), &ClientInfo::default(), UP, "m");
        s.generated(&k("a"), UP, "m", 3);
        s.end(&k("a"), UP, "m", 3, FinalUsage::default(), false);
        let c = &s.report().clients[0];
        assert!(c.estimated);
        assert_eq!(c.completion_tokens, 3);
    }

    #[test]
    fn failures_are_counted_and_release_the_in_flight_slot() {
        let s = Sessions::new(Config::default());
        s.begin(&k("a"), &ClientInfo::default(), UP, "m");
        s.end(&k("a"), UP, "m", 0, FinalUsage::default(), true);
        let c = &s.report().clients[0];
        assert_eq!((c.in_flight, c.errors, c.requests), (0, 1, 1));
        assert!(!c.estimated);
    }

    #[test]
    fn the_heaviest_session_comes_first() {
        let s = Sessions::new(Config::default());
        s.begin(&k("light"), &ClientInfo::default(), UP, "m");
        s.end(&k("light"), UP, "m", 0, FinalUsage::default(), false);
        s.begin(&k("heavy"), &ClientInfo::default(), UP, "m");
        s.begin(&k("heavy"), &ClientInfo::default(), UP, "m");
        s.begin(&k("busy-slow"), &ClientInfo::default(), UP, "m");
        s.begin(&k("fast"), &ClientInfo::default(), UP, "m");
        s.generated(&k("fast"), UP, "m", 100);
        s.end(&k("fast"), UP, "m", 100, FinalUsage::default(), false);

        let order: Vec<_> = s
            .report()
            .clients
            .into_iter()
            .map(|c| c.client_ip)
            .collect();
        assert_eq!(order, ["heavy", "busy-slow", "fast", "light"]);
    }

    #[test]
    fn sessions_go_idle_then_expire_but_never_while_busy() {
        let s = Sessions::new(Config {
            idle_after: Duration::ZERO,
            expire_after: Duration::ZERO,
        });
        s.begin(&k("busy"), &ClientInfo::default(), UP, "m");
        s.begin(&k("done"), &ClientInfo::default(), UP, "m");
        s.end(&k("done"), UP, "m", 0, FinalUsage::default(), false);
        let r = s.report();
        assert_eq!(r.clients.len(), 1);
        assert_eq!(r.clients[0].client_ip, "busy");
        assert!(r.clients[0].active);
    }

    #[test]
    fn the_rate_forgets_tokens_older_than_the_window() {
        let mut rate = Rate::default();
        rate.add(0, 50);
        rate.add(5, 50);
        assert_eq!(rate.per_second(5), 10.0);
        assert_eq!(rate.per_second(RATE_WINDOW.as_secs()), 5.0);
        assert_eq!(rate.per_second(100), 0.0);
    }

    #[test]
    fn two_models_from_one_client_are_one_session() {
        let s = Sessions::new(Config::default());
        s.begin(&k("a"), &ClientInfo::default(), UP, "m1");
        s.begin(
            &k("a"),
            &ClientInfo::default(),
            "http://127.0.0.1:8000",
            "m2",
        );
        let r = s.report();
        assert_eq!(r.clients.len(), 1);
        assert_eq!(r.clients[0].models.len(), 2);
        assert_eq!(r.clients[0].in_flight, 2);
    }

    fn agent(ip: &str, id: &str) -> ClientKey {
        ClientKey {
            ip: ip.into(),
            agent_id: Some(id.into()),
        }
    }

    #[test]
    fn agents_on_one_address_are_separate_sessions_with_their_labels() {
        let s = Sessions::new(Config::default());
        let host = ClientInfo {
            parent_agent_id: None,
            hostname: Some("build-01".into()),
            os: Some("Ubuntu 24.04".into()),
            client: None,
        };
        s.begin(&agent("10.0.0.5", "planner"), &host, UP, "m");
        let sub = ClientInfo {
            parent_agent_id: Some("planner".into()),
            ..ClientInfo::default()
        };
        s.begin(&agent("10.0.0.5", "coder"), &sub, UP, "m");
        s.begin(&agent("10.0.0.5", "coder"), &sub, UP, "m");
        s.begin(&k("10.0.0.5"), &ClientInfo::default(), UP, "m");

        let r = s.report();
        assert_eq!(r.clients.len(), 3);
        let coder = &r.clients[0];
        assert_eq!(coder.agent_id.as_deref(), Some("coder"));
        assert_eq!(coder.parent_agent_id.as_deref(), Some("planner"));
        assert_eq!(coder.in_flight, 2);
        assert_eq!(coder.hostname, None, "never guessed from a sibling");
        let planner = r
            .clients
            .iter()
            .find(|c| c.agent_id.as_deref() == Some("planner"))
            .unwrap();
        assert_eq!(planner.parent_agent_id, None);
        assert_eq!(planner.hostname.as_deref(), Some("build-01"));
        assert_eq!(planner.os.as_deref(), Some("Ubuntu 24.04"));
        let plain = r.clients.iter().find(|c| c.agent_id.is_none()).unwrap();
        assert_eq!(plain.client_ip, "10.0.0.5");
    }

    #[test]
    fn a_label_sent_once_is_kept_when_later_requests_omit_it() {
        let s = Sessions::new(Config::default());
        let a = agent("10.0.0.5", "a");
        let named = ClientInfo {
            hostname: Some("ws-02".into()),
            ..ClientInfo::default()
        };
        s.begin(&a, &named, UP, "m");
        s.begin(&a, &ClientInfo::default(), UP, "m");
        assert_eq!(s.report().clients[0].hostname.as_deref(), Some("ws-02"));
    }

    #[test]
    fn agents_beyond_the_cap_fold_into_the_address() {
        let s = Sessions::new(Config::default());
        let sub = ClientInfo {
            parent_agent_id: Some("p".into()),
            ..ClientInfo::default()
        };
        for i in 0..MAX_AGENTS_PER_IP {
            let key = s.begin(&agent("10.0.0.5", &format!("a{i}")), &sub, UP, "m");
            assert_eq!(key.agent_id, Some(format!("a{i}")));
        }
        let key = s.begin(&agent("10.0.0.5", "one-too-many"), &sub, UP, "m");
        assert_eq!(key, k("10.0.0.5"));
        // Another address has a cap of its own.
        let other = s.begin(&agent("10.0.0.6", "x"), &sub, UP, "m");
        assert_eq!(other.agent_id.as_deref(), Some("x"));

        let r = s.report();
        assert_eq!(r.clients.len(), MAX_AGENTS_PER_IP + 2);
        let folded = r
            .clients
            .iter()
            .find(|c| c.client_ip == "10.0.0.5" && c.agent_id.is_none())
            .unwrap();
        assert_eq!(folded.parent_agent_id, None);
        assert_eq!(folded.requests, 1);
    }
}
