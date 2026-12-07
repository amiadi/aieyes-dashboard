//! Hub mode: one dashboard instance that watches many hosts.
//!
//! Every watched host runs the ordinary dashboard — an **agent** — on its
//! physical Linux host, where it reads the GPUs and finds the engine containers
//! through Docker. The hub subscribes to each agent's `/ws` stream, keeps the
//! latest snapshot of each, and broadcasts all of them together on its own
//! `/ws/hub` stream once per poll interval. Agents need no change and no
//! knowledge of the hub.
//!
//! A host's link is retried forever with capped backoff, so an agent that
//! restarts, or a hub that starts first, recovers on its own.

pub mod registry;

use futures_util::StreamExt;
use registry::{HostEntry, Registry};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, RwLock};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

/// A host whose agent sent nothing for this long is reported stale: the link
/// is up but the figures on screen are old.
const STALE_AFTER: Duration = Duration::from_secs(10);

/// First retry delay after a failed or dropped link; doubles up to the cap.
const BACKOFF_START: Duration = Duration::from_secs(1);
const BACKOFF_CAP: Duration = Duration::from_secs(30);

/// How long a connection attempt may take before it counts as failed.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// The state of the hub's link to one host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkStatus {
    /// Not connected yet since the host was added or the link dropped.
    Connecting,
    /// Connected and receiving snapshots.
    Online,
    /// Connected, but no snapshot for longer than [`STALE_AFTER`].
    Stale,
    /// The last attempt failed; retrying.
    Offline,
}

#[derive(Default)]
struct Live {
    connected: bool,
    ever_failed: bool,
    last_seen: Option<Instant>,
    last_seen_ms: Option<u64>,
    error: Option<String>,
    snapshot: Option<serde_json::Value>,
}

/// One host as the hub reports it on `/ws/hub`.
#[derive(Debug, Serialize)]
pub struct HostReport {
    pub id: String,
    pub name: String,
    pub url: String,
    pub pinned: bool,
    pub status: LinkStatus,
    /// When the last snapshot arrived, in Unix milliseconds.
    pub last_seen_ms: Option<u64>,
    /// Why the last connection attempt failed, while the host is offline.
    pub error: Option<String>,
    /// The agent's latest `/ws` message, unchanged: the same metrics contract
    /// a single-host dashboard reads. Kept while stale or offline so the UI
    /// can show the last known figures, marked by `status`.
    pub snapshot: Option<serde_json::Value>,
}

/// Everything the hub broadcasts in one message.
#[derive(Debug, Serialize)]
pub struct HubMessage {
    pub hosts: Vec<HostReport>,
}

/// The hub: the host registry, one link task per host, and the broadcast.
pub struct Hub {
    pub registry: Arc<Registry>,
    live: RwLock<HashMap<String, Live>>,
    pub tx: broadcast::Sender<String>,
}

impl Hub {
    pub fn new(registry: Arc<Registry>) -> Arc<Self> {
        let (tx, _) = broadcast::channel(16);
        Arc::new(Self {
            registry,
            live: RwLock::new(HashMap::new()),
            tx,
        })
    }

    /// Keeps one link task per registered host, starting and stopping them as
    /// hosts are added and removed. Runs until the registry is dropped.
    pub async fn supervise(self: Arc<Self>) {
        let mut changes = self.registry.subscribe();
        let mut tasks: HashMap<String, (String, JoinHandle<()>)> = HashMap::new();
        loop {
            let hosts = changes.borrow_and_update().clone();
            self.reconcile(&hosts, &mut tasks).await;
            if changes.changed().await.is_err() {
                break;
            }
        }
        for (_, (_, task)) in tasks {
            task.abort();
        }
    }

    async fn reconcile(
        self: &Arc<Self>,
        hosts: &[HostEntry],
        tasks: &mut HashMap<String, (String, JoinHandle<()>)>,
    ) {
        let mut live = self.live.write().await;
        tasks.retain(|id, (url, task)| {
            let keep = hosts.iter().any(|h| &h.id == id && &h.url == url);
            if !keep {
                task.abort();
                live.remove(id);
            }
            keep
        });
        for host in hosts {
            if tasks.contains_key(&host.id) {
                continue;
            }
            live.insert(host.id.clone(), Live::default());
            let task = tokio::spawn(self.clone().link(host.id.clone(), host.url.clone()));
            tasks.insert(host.id.clone(), (host.url.clone(), task));
        }
    }

    /// Connects to one agent and records what it sends, forever.
    async fn link(self: Arc<Self>, id: String, url: String) {
        let ws = registry::ws_url(&url);
        let mut backoff = BACKOFF_START;
        loop {
            let attempt =
                tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(&ws)).await;
            let failure = match attempt {
                Ok(Ok((mut stream, _))) => {
                    tracing::info!("hub: connected to {id} at {ws}");
                    backoff = BACKOFF_START;
                    self.update(&id, |l| {
                        l.connected = true;
                        l.error = None;
                    })
                    .await;
                    let reason = loop {
                        match stream.next().await {
                            Some(Ok(Message::Text(text))) => self.record(&id, text.as_str()).await,
                            Some(Ok(Message::Close(_))) | None => {
                                break "the agent closed the connection".to_string()
                            }
                            Some(Ok(_)) => {}
                            Some(Err(err)) => break err.to_string(),
                        }
                    };
                    reason
                }
                Ok(Err(err)) => err.to_string(),
                Err(_) => "connection timed out".to_string(),
            };
            tracing::warn!("hub: link to {id} at {ws} down ({failure}); retrying in {backoff:?}");
            self.update(&id, |l| {
                l.connected = false;
                l.ever_failed = true;
                l.error = Some(failure);
            })
            .await;
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(BACKOFF_CAP);
        }
    }

    async fn record(&self, id: &str, text: &str) {
        let snapshot = match serde_json::from_str::<serde_json::Value>(text) {
            Ok(value) => value,
            Err(err) => {
                tracing::debug!("hub: {id} sent a message that is not JSON: {err}");
                return;
            }
        };
        self.update(id, |l| {
            l.last_seen = Some(Instant::now());
            l.last_seen_ms = Some(unix_ms());
            l.snapshot = Some(snapshot);
        })
        .await;
    }

    async fn update(&self, id: &str, f: impl FnOnce(&mut Live)) {
        if let Some(live) = self.live.write().await.get_mut(id) {
            f(live);
        }
    }

    /// The hub's view of every host right now, in registry order.
    pub async fn report(&self) -> HubMessage {
        let hosts = self.registry.list().await;
        let live = self.live.read().await;
        let now = Instant::now();
        HubMessage {
            hosts: hosts
                .into_iter()
                .map(|host| {
                    let l = live.get(&host.id);
                    HostReport {
                        status: l.map_or(LinkStatus::Connecting, |l| status_of(l, now)),
                        last_seen_ms: l.and_then(|l| l.last_seen_ms),
                        error: l.and_then(|l| (!l.connected).then(|| l.error.clone()).flatten()),
                        snapshot: l.and_then(|l| l.snapshot.clone()),
                        id: host.id,
                        name: host.name,
                        url: host.url,
                        pinned: host.pinned,
                    }
                })
                .collect(),
        }
    }

    /// Broadcasts [`Hub::report`] on `/ws/hub` every `interval`.
    pub async fn broadcast_every(self: Arc<Self>, interval: Duration) {
        let mut tick = tokio::time::interval(interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if self.tx.receiver_count() == 0 {
                continue;
            }
            match serde_json::to_string(&self.report().await) {
                Ok(json) => {
                    let _ = self.tx.send(json);
                }
                Err(err) => tracing::error!("hub: serializing the hub message failed: {err}"),
            }
        }
    }
}

fn status_of(live: &Live, now: Instant) -> LinkStatus {
    match (live.connected, live.last_seen) {
        (true, Some(seen)) if now.duration_since(seen) > STALE_AFTER => LinkStatus::Stale,
        (true, Some(_)) => LinkStatus::Online,
        // Connected, first snapshot not in yet.
        (true, None) => LinkStatus::Connecting,
        (false, _) if live.ever_failed => LinkStatus::Offline,
        (false, _) => LinkStatus::Connecting,
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::ws::{Message as AxMessage, WebSocketUpgrade};
    use axum::routing::get;

    /// A stand-in agent: an HTTP server whose `/ws` sends `messages`, one
    /// every 50 ms, then holds the connection open.
    async fn fake_agent(messages: Vec<&'static str>) -> String {
        let app = axum::Router::new().route(
            "/ws",
            get(move |ws: WebSocketUpgrade| {
                let messages = messages.clone();
                async move {
                    ws.on_upgrade(move |mut socket| async move {
                        for m in messages {
                            if socket.send(AxMessage::Text(m.into())).await.is_err() {
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        tokio::time::sleep(Duration::from_secs(60)).await;
                    })
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    async fn hub_with(pinned: Vec<HostEntry>) -> (Arc<Hub>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(Registry::open(dir.path(), false, pinned).await);
        let hub = Hub::new(registry);
        tokio::spawn(hub.clone().supervise());
        (hub, dir)
    }

    async fn wait_for(hub: &Hub, ok: impl Fn(&HubMessage) -> bool) -> HubMessage {
        for _ in 0..100 {
            let report = hub.report().await;
            if ok(&report) {
                return report;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("condition not met: {:?}", hub.report().await);
    }

    #[tokio::test]
    async fn the_hub_reports_each_agents_latest_snapshot() {
        let a = fake_agent(vec![r#"{"n":1}"#, r#"{"n":2}"#]).await;
        let b = fake_agent(vec![r#"{"n":10}"#]).await;
        let pinned = vec![
            registry::parse_pinned(&format!("a={a}")).unwrap(),
            registry::parse_pinned(&format!("b={b}")).unwrap(),
        ];
        let (hub, _dir) = hub_with(pinned).await;

        let report = wait_for(&hub, |r| {
            r.hosts[0].snapshot == Some(serde_json::json!({"n": 2}))
                && r.hosts[1].snapshot.is_some()
        })
        .await;
        assert_eq!(report.hosts[0].status, LinkStatus::Online);
        assert_eq!(report.hosts[1].snapshot, Some(serde_json::json!({"n": 10})));
        assert!(report.hosts[0].last_seen_ms.is_some());
        assert_eq!(report.hosts[0].error, None);
    }

    #[tokio::test]
    async fn an_unreachable_agent_is_offline_with_the_reason() {
        // A port nothing listens on: bind, note it, release it.
        let addr = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let pinned = vec![registry::parse_pinned(&format!("dead=http://{addr}")).unwrap()];
        let (hub, _dir) = hub_with(pinned).await;

        let report = wait_for(&hub, |r| r.hosts[0].status == LinkStatus::Offline).await;
        assert!(report.hosts[0].error.is_some());
        assert!(report.hosts[0].snapshot.is_none());
    }

    #[tokio::test]
    async fn hosts_added_and_removed_at_runtime_start_and_stop_their_links() {
        let a = fake_agent(vec![r#"{"n":1}"#]).await;
        let (hub, _dir) = hub_with(Vec::new()).await;
        assert!(hub.report().await.hosts.is_empty());

        let added = hub.registry.add("a", &a).await.unwrap();
        wait_for(&hub, |r| {
            r.hosts.len() == 1 && r.hosts[0].status == LinkStatus::Online
        })
        .await;

        hub.registry.remove(&added.id).await.unwrap();
        wait_for(&hub, |r| r.hosts.is_empty()).await;
        // The registry changes first; the supervisor drops the link after.
        for _ in 0..100 {
            if hub.live.read().await.is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the removed host's link was not dropped");
    }

    #[test]
    fn a_connected_host_with_old_figures_is_stale() {
        let now = Instant::now();
        let fresh = Live {
            connected: true,
            last_seen: Some(now),
            ..Live::default()
        };
        assert_eq!(status_of(&fresh, now), LinkStatus::Online);
        assert_eq!(
            status_of(&fresh, now + STALE_AFTER + Duration::from_secs(1)),
            LinkStatus::Stale
        );
        let failed = Live {
            ever_failed: true,
            ..Live::default()
        };
        assert_eq!(status_of(&failed, now), LinkStatus::Offline);
        assert_eq!(status_of(&Live::default(), now), LinkStatus::Connecting);
    }
}
