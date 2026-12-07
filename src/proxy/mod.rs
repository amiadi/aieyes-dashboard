//! The session proxy: a pass-through in front of an engine that sees who is
//! asking.
//!
//! Neither Ollama nor vLLM tells anyone but the client who made a request or
//! what it cost. So the agent can listen on a port of its own, forward
//! everything it receives to the engine unchanged — bodies streamed both
//! ways, nothing buffered but an inference request's JSON body — and account
//! each inference request to the client's source address. Clients point at
//! the proxy's port instead of the engine's. See ADR-0007.
//!
//! Each `--proxy LISTEN=UPSTREAM` is one listener. The proxy sets no timeout
//! on a request or a response: a long generation is never cut off.

pub mod parse;
pub mod sessions;

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderName, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{Stream, StreamExt};
use parse::{Observer, Route};
use sessions::{FinalUsage, ProxyRoute, Sessions};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

/// Largest inference request body the proxy reads to find the model. Chat
/// requests with images are the big ones; this is far above them.
pub const MAX_INFERENCE_BODY_BYTES: usize = 64 * 1024 * 1024;

/// One `--proxy` listener.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxySpec {
    pub listen: SocketAddr,
    /// `http://host:port`, no trailing slash.
    pub upstream: String,
}

/// Parses `LISTEN=UPSTREAM`, e.g. `0.0.0.0:11435=http://127.0.0.1:11434`.
pub fn parse_spec(spec: &str) -> Result<ProxySpec, String> {
    let (listen, upstream) = spec
        .split_once('=')
        .ok_or_else(|| format!("'{spec}' is not LISTEN=UPSTREAM"))?;
    let listen: SocketAddr = listen
        .trim()
        .parse()
        .map_err(|_| format!("'{listen}' is not an address:port to listen on"))?;
    let upstream = upstream.trim().trim_end_matches('/');
    let authority = upstream
        .strip_prefix("http://")
        .ok_or_else(|| format!("'{upstream}' must start with http://"))?;
    if authority.is_empty() || authority.contains('/') {
        return Err(format!("'{upstream}' is not http://host:port"));
    }
    Ok(ProxySpec {
        listen,
        upstream: upstream.to_string(),
    })
}

/// What every listener shares.
pub struct Proxy {
    client: reqwest::Client,
    sessions: Arc<Sessions>,
    trust_forwarded: bool,
}

impl Proxy {
    /// `trust_forwarded`: take the client address from `X-Forwarded-For`
    /// when present, for a proxy that itself sits behind a load balancer.
    pub fn new(sessions: Arc<Sessions>, trust_forwarded: bool) -> Arc<Self> {
        let client = reqwest::Client::builder()
            // The engine is on this host or this network; an HTTP(S)_PROXY
            // meant for the internet must not catch it.
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .tcp_nodelay(true)
            .pool_max_idle_per_host(512)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("a plain HTTP client always builds");
        Arc::new(Self {
            client,
            sessions,
            trust_forwarded,
        })
    }

    /// Binds `spec.listen` and serves until the process ends.
    pub async fn serve(self: Arc<Self>, spec: ProxySpec) -> std::io::Result<()> {
        let listener = tokio::net::TcpListener::bind(spec.listen).await?;
        tracing::info!(
            "Session proxy listening on {} -> {}",
            spec.listen,
            spec.upstream
        );
        self.sessions.add_route(ProxyRoute {
            listen: spec.listen.to_string(),
            upstream: spec.upstream.clone(),
        });
        let app = router(self, spec.upstream);
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    }
}

fn router(proxy: Arc<Proxy>, upstream: String) -> axum::Router {
    axum::Router::new()
        .fallback(forward)
        .with_state(Arc::new(Listener { proxy, upstream }))
}

struct Listener {
    proxy: Arc<Proxy>,
    upstream: String,
}

/// Headers that belong to one connection and are never forwarded.
const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

fn forwardable(headers: &HeaderMap) -> HeaderMap {
    let mut out = headers.clone();
    // Headers the Connection header names are hop-by-hop too.
    let named: Vec<HeaderName> = headers
        .get_all("connection")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|n| HeaderName::try_from(n.trim()).ok())
        .collect();
    for name in HOP_BY_HOP.iter().copied() {
        out.remove(name);
    }
    for name in named {
        out.remove(name);
    }
    out.remove("host");
    out.remove("content-length");
    out
}

fn client_ip(headers: &HeaderMap, peer: SocketAddr, trust_forwarded: bool) -> String {
    if trust_forwarded {
        let forwarded = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
            .map(str::trim)
            .and_then(|ip| ip.parse::<std::net::IpAddr>().ok());
        if let Some(ip) = forwarded {
            return ip.to_string();
        }
    }
    peer.ip().to_canonical().to_string()
}

async fn forward(
    State(listener): State<Arc<Listener>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    let started = Instant::now();
    let proxy = &listener.proxy;
    let (parts, body) = request.into_parts();
    let path_and_query = parts
        .uri
        .path_and_query()
        .map_or("/", |p| p.as_str())
        .to_string();
    let url = format!("{}{}", listener.upstream, path_and_query);
    let route = Route::of(&parts.method, parts.uri.path());
    let headers = forwardable(&parts.headers);

    let mut upstream = proxy
        .client
        .request(parts.method.clone(), &url)
        .headers(headers);

    // An inference request's body is read whole to name its model; any
    // other body streams straight through.
    let tracked = match route {
        Some(route) => {
            let bytes = match axum::body::to_bytes(body, MAX_INFERENCE_BODY_BYTES).await {
                Ok(bytes) => bytes,
                Err(_) => {
                    return (
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "request body too large for the session proxy",
                    )
                        .into_response()
                }
            };
            let model = parse::model_of(&bytes);
            upstream = upstream.body(bytes);
            let client = client_ip(&parts.headers, peer, proxy.trust_forwarded);
            proxy.sessions.begin(&client, &listener.upstream, &model);
            Some(Tracked {
                sessions: proxy.sessions.clone(),
                client,
                upstream: listener.upstream.clone(),
                model,
                started,
                observer: Observer::new(route),
                counted: 0,
                first_token: false,
                failed: false,
                ended: false,
            })
        }
        None => {
            upstream = upstream.body(reqwest::Body::wrap_stream(body.into_data_stream()));
            None
        }
    }
    .map(Box::new);

    let response = match upstream.send().await {
        Ok(response) => response,
        Err(err) => {
            tracing::warn!("session proxy: {url} failed: {err}");
            // Dropping `tracked` records the request as failed.
            drop(tracked);
            return (StatusCode::BAD_GATEWAY, format!("upstream engine: {err}")).into_response();
        }
    };

    let status = response.status();
    let mut builder = Response::builder().status(status);
    if let Some(headers) = builder.headers_mut() {
        *headers = forwardable(response.headers());
        if let Some(length) = response.headers().get("content-length") {
            headers.insert("content-length", length.clone());
        }
    }
    let stream = response.bytes_stream();
    let body = match tracked {
        Some(mut tracked) => {
            tracked.failed = !status.is_success();
            Body::from_stream(TrackedStream {
                inner: Box::pin(stream),
                tracked,
            })
        }
        None => Body::from_stream(stream),
    };
    builder
        .body(body)
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

/// One inference request in flight. Its end is recorded exactly once, when
/// the response ends or — client gone, error — when it is dropped.
struct Tracked {
    sessions: Arc<Sessions>,
    client: String,
    upstream: String,
    model: String,
    started: Instant,
    observer: Observer,
    counted: u64,
    first_token: bool,
    failed: bool,
    ended: bool,
}

impl Tracked {
    fn observe(&mut self, chunks: u64) {
        if chunks == 0 {
            return;
        }
        if !self.first_token {
            self.first_token = true;
            self.sessions.first_token(
                &self.client,
                &self.upstream,
                &self.model,
                self.started.elapsed(),
            );
        }
        self.counted += chunks;
        self.sessions
            .generated(&self.client, &self.upstream, &self.model, chunks);
    }

    fn end(&mut self) {
        if self.ended {
            return;
        }
        self.ended = true;
        let chunks = self.observer.finish().chunks;
        self.observe(chunks);
        self.sessions.end(
            &self.client,
            &self.upstream,
            &self.model,
            self.counted,
            FinalUsage {
                prompt_tokens: self.observer.prompt_tokens,
                completion_tokens: self.observer.completion_tokens,
            },
            self.failed,
        );
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        if !self.ended {
            // The response did not run to its end: the client left, or the
            // engine broke off.
            if !self.first_token && self.observer.completion_tokens.is_none() {
                self.failed = true;
            }
            self.end();
        }
    }
}

type ByteStream = Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send>>;

/// The engine's response body, passed on chunk by chunk and read on the way.
struct TrackedStream {
    inner: ByteStream,
    tracked: Box<Tracked>,
}

impl Stream for TrackedStream {
    type Item = reqwest::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let polled = self.inner.poll_next_unpin(cx);
        match &polled {
            Poll::Ready(Some(Ok(bytes))) => {
                let chunks = self.tracked.observer.feed(bytes).chunks;
                self.tracked.observe(chunks);
            }
            Poll::Ready(Some(Err(_))) => {
                self.tracked.failed = true;
                self.tracked.end();
            }
            Poll::Ready(None) => self.tracked.end(),
            Poll::Pending => {}
        }
        polled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::{get, post};

    #[test]
    fn a_spec_is_listen_equals_upstream() {
        let spec = parse_spec("0.0.0.0:11435=http://127.0.0.1:11434/").unwrap();
        assert_eq!(spec.listen, "0.0.0.0:11435".parse().unwrap());
        assert_eq!(spec.upstream, "http://127.0.0.1:11434");
        assert!(parse_spec("11435=http://a:1").is_err());
        assert!(parse_spec("0.0.0.0:1=https://a:1").is_err());
        assert!(parse_spec("0.0.0.0:1=http://a:1/v1").is_err());
        assert!(parse_spec("0.0.0.0:1").is_err());
    }

    #[test]
    fn hop_by_hop_headers_are_not_forwarded() {
        let mut h = HeaderMap::new();
        h.insert("connection", "keep-alive, x-private".parse().unwrap());
        h.insert("x-private", "1".parse().unwrap());
        h.insert("keep-alive", "timeout=5".parse().unwrap());
        h.insert("host", "proxy:11435".parse().unwrap());
        h.insert("authorization", "Bearer k".parse().unwrap());
        h.insert("content-type", "application/json".parse().unwrap());
        let out = forwardable(&h);
        assert_eq!(out.len(), 2);
        assert!(out.contains_key("authorization"));
        assert!(out.contains_key("content-type"));
    }

    #[test]
    fn the_client_is_the_peer_unless_forwarding_is_trusted() {
        let peer: SocketAddr = "[::ffff:10.0.0.9]:5555".parse().unwrap();
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", "192.168.1.7, 10.0.0.1".parse().unwrap());
        assert_eq!(client_ip(&h, peer, false), "10.0.0.9");
        assert_eq!(client_ip(&h, peer, true), "192.168.1.7");
        h.insert("x-forwarded-for", "garbage".parse().unwrap());
        assert_eq!(client_ip(&h, peer, true), "10.0.0.9");
    }

    /// A stand-in engine: Ollama's streaming chat, OpenAI's streaming chat
    /// without usage, an echo route, and a route that fails.
    async fn fake_engine() -> String {
        let app = axum::Router::new()
            .route(
                "/api/chat",
                post(|| async {
                    let lines = [
                        "{\"message\":{\"content\":\"a\"},\"done\":false}\n",
                        "{\"message\":{\"content\":\"b\"},\"done\":false}\n",
                        "{\"message\":{\"content\":\"\"},\"done\":true,\"prompt_eval_count\":7,\"eval_count\":2}\n",
                    ];
                    let stream = futures_util::stream::iter(lines).then(|l| async move {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        Ok::<_, std::io::Error>(Bytes::from(l))
                    });
                    Response::builder()
                        .header("content-type", "application/x-ndjson")
                        .body(Body::from_stream(stream))
                        .unwrap()
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|| async {
                    concat!(
                        "data: {\"object\":\"chat.completion.chunk\",\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n",
                        "data: {\"object\":\"chat.completion.chunk\",\"choices\":[{\"delta\":{\"content\":\"y\"}}]}\n\n",
                        "data: {\"object\":\"chat.completion.chunk\",\"choices\":[{\"delta\":{\"content\":\"z\"}}]}\n\n",
                        "data: [DONE]\n\n"
                    )
                }),
            )
            .route(
                "/echo",
                post(|headers: HeaderMap, body: Bytes| async move {
                    let auth = headers
                        .get("authorization")
                        .map(|v| v.to_str().unwrap().to_string())
                        .unwrap_or_default();
                    format!("{auth}|{}", String::from_utf8_lossy(&body))
                }),
            )
            .route("/api/tags", get(|| async { "{\"models\":[]}" }))
            .route(
                "/api/generate",
                post(|| async { (StatusCode::NOT_FOUND, "{\"error\":\"model not found\"}") }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    async fn proxy_to(upstream: &str) -> (String, Arc<Sessions>) {
        let sessions = Arc::new(Sessions::new(sessions::Config::default()));
        let proxy = Proxy::new(sessions.clone(), false);
        let app = router(proxy, upstream.to_string());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap()
        });
        (format!("http://{addr}"), sessions)
    }

    fn http() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    #[tokio::test]
    async fn an_ollama_stream_passes_through_unchanged_and_is_accounted() {
        let engine = fake_engine().await;
        let (proxy, sessions) = proxy_to(&engine).await;
        let body = http()
            .post(format!("{proxy}/api/chat"))
            .body(r#"{"model":"llama3:8b","messages":[]}"#)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(body.lines().count(), 3);
        assert!(body.contains("\"eval_count\":2"));

        let report = sessions.report();
        let c = &report.clients[0];
        assert_eq!(c.client_ip, "127.0.0.1");
        assert_eq!((c.requests, c.in_flight, c.errors), (1, 0, 0));
        assert_eq!((c.prompt_tokens, c.completion_tokens), (7, 2));
        assert!(!c.estimated);
        assert!(c.mean_ttft_ms.is_some());
        assert_eq!(c.models[0].model, "llama3:8b");
        assert_eq!(c.models[0].upstream, engine);
    }

    #[tokio::test]
    async fn an_openai_stream_without_usage_is_counted_by_chunk() {
        let engine = fake_engine().await;
        let (proxy, sessions) = proxy_to(&engine).await;
        http()
            .post(format!("{proxy}/v1/chat/completions"))
            .body(r#"{"model":"Qwen/Qwen3-32B","stream":true}"#)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let c = &sessions.report().clients[0];
        assert_eq!(c.completion_tokens, 3);
        assert!(c.estimated);
    }

    #[tokio::test]
    async fn other_requests_pass_through_untracked_with_headers_and_body() {
        let engine = fake_engine().await;
        let (proxy, sessions) = proxy_to(&engine).await;
        let echoed = http()
            .post(format!("{proxy}/echo"))
            .header("authorization", "Bearer secret")
            .body("hello")
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(echoed, "Bearer secret|hello");
        let tags = http()
            .get(format!("{proxy}/api/tags"))
            .send()
            .await
            .unwrap();
        assert_eq!(tags.status(), 200);
        assert!(sessions.report().clients.is_empty());
    }

    #[tokio::test]
    async fn an_engine_error_is_passed_on_and_counted() {
        let engine = fake_engine().await;
        let (proxy, sessions) = proxy_to(&engine).await;
        let response = http()
            .post(format!("{proxy}/api/generate"))
            .body(r#"{"model":"missing"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 404);
        assert!(response.text().await.unwrap().contains("model not found"));
        let c = &sessions.report().clients[0];
        assert_eq!((c.errors, c.in_flight), (1, 0));
    }

    #[tokio::test]
    async fn an_unreachable_engine_is_a_bad_gateway_and_frees_the_slot() {
        let dead = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", l.local_addr().unwrap())
        };
        let (proxy, sessions) = proxy_to(&dead).await;
        let response = http()
            .post(format!("{proxy}/api/chat"))
            .body(r#"{"model":"m"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 502);
        let c = &sessions.report().clients[0];
        assert_eq!((c.errors, c.in_flight), (1, 0));
    }

    #[tokio::test]
    async fn a_client_that_leaves_mid_stream_frees_its_slot() {
        let engine = fake_engine().await;
        let (proxy, sessions) = proxy_to(&engine).await;
        let mut response = http()
            .post(format!("{proxy}/api/chat"))
            .body(r#"{"model":"m"}"#)
            .send()
            .await
            .unwrap();
        response.chunk().await.unwrap();
        drop(response);
        for _ in 0..100 {
            if sessions.report().clients[0].in_flight == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the in-flight slot was not released");
    }
}
