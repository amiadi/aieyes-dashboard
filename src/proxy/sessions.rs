//! Who is using the engines behind the proxy, and how hard.
//!
//! A **session** is one client address. The engines' APIs have no notion of a
//! session, so the proxy defines one: every request from the same source IP
//! within [`Config::expire_after`] of the last belongs to it. A session is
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
    inner: Mutex<HashMap<String, Session>>,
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
            start: Instant::now(),
        }
    }

    pub fn add_route(&self, route: ProxyRoute) {
        lock(&self.routes).push(route);
    }

    fn second(&self, at: Instant) -> u64 {
        at.duration_since(self.start).as_secs()
    }

    fn with_usage<R>(
        &self,
        client: &str,
        upstream: &str,
        model: &str,
        f: impl FnOnce(&mut Usage, u64) -> R,
    ) -> R {
        let now = Instant::now();
        let second = self.second(now);
        let mut inner = lock(&self.inner);
        let session = inner.entry(client.to_string()).or_insert_with(|| Session {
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

    /// A request started.
    pub fn begin(&self, client: &str, upstream: &str, model: &str) {
        self.with_usage(client, upstream, model, |u, _| {
            u.in_flight += 1;
            u.requests += 1;
        });
    }

    /// The first generated content arrived, `ttft` after the request began.
    pub fn first_token(&self, client: &str, upstream: &str, model: &str, ttft: Duration) {
        self.with_usage(client, upstream, model, |u, _| {
            u.ttft_ms_sum += ttft.as_secs_f64() * 1000.0;
            u.ttft_count += 1;
        });
    }

    /// `tokens` more were generated, as counted from the stream.
    pub fn generated(&self, client: &str, upstream: &str, model: &str, tokens: u64) {
        self.with_usage(client, upstream, model, |u, second| {
            u.completion_tokens += tokens;
            u.rate.add(second, tokens);
        });
    }

    /// The request ended. `counted` is what [`Sessions::generated`] was told
    /// for it; `usage` is what the engine reported, if anything.
    pub fn end(
        &self,
        client: &str,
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
        let mut inner = lock(&self.inner);
        inner.retain(|_, s| {
            let busy = s.models.values().any(|u| u.in_flight > 0);
            busy || now.duration_since(s.last_seen) < self.config.expire_after
        });

        let mut clients: Vec<SessionReport> = inner
            .iter_mut()
            .map(|(ip, s)| {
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
                    client_ip: ip.clone(),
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

    #[test]
    fn a_session_counts_requests_tokens_and_in_flight_per_model() {
        let s = Sessions::new(Config::default());
        s.begin("10.0.0.9", UP, "llama3");
        s.first_token("10.0.0.9", UP, "llama3", Duration::from_millis(120));
        s.generated("10.0.0.9", UP, "llama3", 5);

        let r = s.report();
        let c = &r.clients[0];
        assert_eq!(c.client_ip, "10.0.0.9");
        assert!(c.active);
        assert_eq!(c.in_flight, 1);
        assert_eq!(c.completion_tokens, 5);
        assert_eq!(c.tokens_per_s, 5.0 / RATE_WINDOW.as_secs_f64());
        assert_eq!(c.mean_ttft_ms, Some(120.0));

        s.end(
            "10.0.0.9",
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
        s.begin("a", UP, "m");
        s.generated("a", UP, "m", 10);
        let usage = FinalUsage {
            prompt_tokens: None,
            completion_tokens: Some(7),
        };
        s.end("a", UP, "m", 10, usage, false);
        assert_eq!(s.report().clients[0].completion_tokens, 7);
    }

    #[test]
    fn a_count_without_a_reported_figure_is_estimated() {
        let s = Sessions::new(Config::default());
        s.begin("a", UP, "m");
        s.generated("a", UP, "m", 3);
        s.end("a", UP, "m", 3, FinalUsage::default(), false);
        let c = &s.report().clients[0];
        assert!(c.estimated);
        assert_eq!(c.completion_tokens, 3);
    }

    #[test]
    fn failures_are_counted_and_release_the_in_flight_slot() {
        let s = Sessions::new(Config::default());
        s.begin("a", UP, "m");
        s.end("a", UP, "m", 0, FinalUsage::default(), true);
        let c = &s.report().clients[0];
        assert_eq!((c.in_flight, c.errors, c.requests), (0, 1, 1));
        assert!(!c.estimated);
    }

    #[test]
    fn the_heaviest_session_comes_first() {
        let s = Sessions::new(Config::default());
        s.begin("light", UP, "m");
        s.end("light", UP, "m", 0, FinalUsage::default(), false);
        s.begin("heavy", UP, "m");
        s.begin("heavy", UP, "m");
        s.begin("busy-slow", UP, "m");
        s.begin("fast", UP, "m");
        s.generated("fast", UP, "m", 100);
        s.end("fast", UP, "m", 100, FinalUsage::default(), false);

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
        s.begin("busy", UP, "m");
        s.begin("done", UP, "m");
        s.end("done", UP, "m", 0, FinalUsage::default(), false);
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
        s.begin("a", UP, "m1");
        s.begin("a", "http://127.0.0.1:8000", "m2");
        let r = s.report();
        assert_eq!(r.clients.len(), 1);
        assert_eq!(r.clients[0].models.len(), 2);
        assert_eq!(r.clients[0].in_flight, 2);
    }
}
