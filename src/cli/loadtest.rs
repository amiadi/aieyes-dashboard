//! `aieyes-dashboard loadtest`: many concurrent streaming clients against one
//! engine URL, measuring time to first token and total time per request.
//!
//! Run it once against the engine directly and once through the session
//! proxy (`--compare`) to see what the proxy adds. It ships in the same binary
//! so it can run inside an air-gapped network with nothing else installed.

use futures_util::StreamExt;
use std::time::{Duration, Instant};

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Api {
    /// Ollama's /api/chat, streamed.
    Ollama,
    /// OpenAI-compatible /v1/chat/completions, streamed (vLLM, Ollama).
    Openai,
}

#[derive(clap::Args, Debug, Clone)]
pub struct LoadtestArgs {
    /// Engine (or proxy) base URL, e.g. http://127.0.0.1:11435
    #[arg(long)]
    pub url: String,
    /// A second base URL to run the same test against afterwards, and report
    /// the difference — typically the engine direct vs. through the proxy.
    #[arg(long)]
    pub compare: Option<String>,
    #[arg(long, value_enum, default_value_t = Api::Openai)]
    pub api: Api,
    /// Model name to request.
    #[arg(long, default_value = "mock-model")]
    pub model: String,
    /// Concurrent clients.
    #[arg(long, default_value_t = 115)]
    pub concurrency: usize,
    /// Requests each client sends, one after another.
    #[arg(long, default_value_t = 4)]
    pub requests: usize,
    /// Tokens to ask for per request.
    #[arg(long, default_value_t = 128)]
    pub max_tokens: u64,
    /// Prompt text to send.
    #[arg(long, default_value = "Write one sentence about the sea.")]
    pub prompt: String,
    /// Bearer token to send, for an engine started with an API key.
    #[arg(long, env = "AIEYES_DASHBOARD_LOADTEST_API_KEY")]
    pub api_key: Option<String>,
}

#[derive(Debug, Default)]
pub struct Results {
    pub ok: usize,
    pub errors: usize,
    pub first_error: Option<String>,
    pub ttft_ms: Vec<f64>,
    pub total_ms: Vec<f64>,
    pub chunks: u64,
    pub wall: Duration,
}

impl Results {
    fn percentile(sorted: &[f64], p: f64) -> f64 {
        if sorted.is_empty() {
            return f64::NAN;
        }
        let rank = (p / 100.0 * (sorted.len() - 1) as f64).round() as usize;
        sorted[rank.min(sorted.len() - 1)]
    }

    /// p50, p95, p99, max of `values`.
    pub fn summary(values: &[f64]) -> [f64; 4] {
        let mut v = values.to_vec();
        v.sort_by(f64::total_cmp);
        [
            Self::percentile(&v, 50.0),
            Self::percentile(&v, 95.0),
            Self::percentile(&v, 99.0),
            v.last().copied().unwrap_or(f64::NAN),
        ]
    }
}

pub async fn run(args: LoadtestArgs) -> Result<(), String> {
    let first = measure(&args, &args.url).await?;
    print(&args.url, &args, &first);
    if let Some(other) = &args.compare {
        let second = measure(&args, other).await?;
        print(other, &args, &second);
        let [a50, a95, a99, _] = Results::summary(&first.ttft_ms);
        let [b50, b95, b99, _] = Results::summary(&second.ttft_ms);
        let [c50, c95, c99, _] = Results::summary(&first.total_ms);
        let [d50, d95, d99, _] = Results::summary(&second.total_ms);
        println!("\nDifference ({other} minus {}), ms:", args.url);
        println!(
            "  TTFT   p50 {:+8.1}  p95 {:+8.1}  p99 {:+8.1}",
            b50 - a50,
            b95 - a95,
            b99 - a99
        );
        println!(
            "  Total  p50 {:+8.1}  p95 {:+8.1}  p99 {:+8.1}",
            d50 - c50,
            d95 - c95,
            d99 - c99
        );
    }
    if first.errors > 0 {
        return Err(format!("{} request(s) failed", first.errors));
    }
    Ok(())
}

fn print(url: &str, args: &LoadtestArgs, r: &Results) {
    let [t50, t95, t99, tmax] = Results::summary(&r.ttft_ms);
    let [a50, a95, a99, amax] = Results::summary(&r.total_ms);
    println!(
        "\n{url}  ({:?}, {} clients x {} requests, {} tokens each)",
        args.api, args.concurrency, args.requests, args.max_tokens
    );
    println!("  ok {}  errors {}", r.ok, r.errors);
    if let Some(e) = &r.first_error {
        println!("  first error: {e}");
    }
    println!("  TTFT ms   p50 {t50:8.1}  p95 {t95:8.1}  p99 {t99:8.1}  max {tmax:8.1}");
    println!("  Total ms  p50 {a50:8.1}  p95 {a95:8.1}  p99 {a99:8.1}  max {amax:8.1}");
    println!(
        "  Streamed chunks {}  ({:.0}/s over {:.1} s)",
        r.chunks,
        r.chunks as f64 / r.wall.as_secs_f64().max(f64::EPSILON),
        r.wall.as_secs_f64()
    );
}

pub async fn measure(args: &LoadtestArgs, base: &str) -> Result<Results, String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .pool_max_idle_per_host(args.concurrency)
        .tcp_nodelay(true)
        .build()
        .map_err(|e| e.to_string())?;
    let base = base.trim_end_matches('/').to_string();
    let started = Instant::now();
    let workers = (0..args.concurrency).map(|_| {
        let client = client.clone();
        let base = base.clone();
        let args = args.clone();
        tokio::spawn(async move {
            let mut out = Vec::with_capacity(args.requests);
            for _ in 0..args.requests {
                out.push(one(&client, &base, &args).await);
            }
            out
        })
    });
    let mut results = Results::default();
    for worker in futures_util::future::join_all(workers).await {
        for outcome in worker.map_err(|e| e.to_string())? {
            match outcome {
                Ok((ttft, total, chunks)) => {
                    results.ok += 1;
                    results.ttft_ms.push(ttft.as_secs_f64() * 1000.0);
                    results.total_ms.push(total.as_secs_f64() * 1000.0);
                    results.chunks += chunks;
                }
                Err(e) => {
                    results.errors += 1;
                    results.first_error.get_or_insert(e);
                }
            }
        }
    }
    results.wall = started.elapsed();
    Ok(results)
}

async fn one(
    client: &reqwest::Client,
    base: &str,
    args: &LoadtestArgs,
) -> Result<(Duration, Duration, u64), String> {
    let (path, body) = match args.api {
        Api::Ollama => (
            "/api/chat",
            serde_json::json!({"model": args.model, "stream": true,
                "messages": [{"role": "user", "content": args.prompt}],
                "options": {"num_predict": args.max_tokens}}),
        ),
        Api::Openai => (
            "/v1/chat/completions",
            serde_json::json!({"model": args.model, "stream": true, "max_tokens": args.max_tokens,
                "messages": [{"role": "user", "content": args.prompt}]}),
        ),
    };
    let start = Instant::now();
    let mut request = client.post(format!("{base}{path}")).json(&body);
    if let Some(key) = &args.api_key {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.map_err(|e| e.to_string())?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        return Err(format!(
            "HTTP {status}: {}",
            text.chars().take(200).collect::<String>()
        ));
    }
    let mut stream = response.bytes_stream();
    let mut ttft = None;
    let mut chunks = 0;
    while let Some(piece) = stream.next().await {
        let piece = piece.map_err(|e| e.to_string())?;
        if piece.is_empty() {
            continue;
        }
        ttft.get_or_insert_with(|| start.elapsed());
        chunks += piece.iter().filter(|&&b| b == b'\n').count() as u64;
    }
    let total = start.elapsed();
    Ok((ttft.unwrap_or(total), total, chunks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_pick_by_rank() {
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        let [p50, p95, p99, max] = Results::summary(&v);
        assert_eq!((p50, p95, p99, max), (51.0, 95.0, 99.0, 100.0));
        assert!(Results::summary(&[])[0].is_nan());
    }

    /// The whole chain at small scale: the mock engine, the proxy in front of
    /// it, and the load test through both. Every request succeeds, and the
    /// proxy accounts every one of them to the client.
    #[tokio::test]
    async fn the_load_test_runs_against_the_mock_through_the_proxy() {
        use crate::cli::mock_engine::{router, MockEngineArgs};
        use crate::proxy::{sessions, Proxy, ProxySpec};
        use std::sync::Arc;

        let engine = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let engine_addr = engine.local_addr().unwrap();
        let mock = MockEngineArgs {
            listen: engine_addr,
            tokens: 8,
            token_interval_ms: 2,
            ttft_ms: 5,
            model: "m".into(),
            api_key: None,
        };
        tokio::spawn(async move { axum::serve(engine, router(mock)).await.unwrap() });

        let proxy_addr = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let sessions = Arc::new(sessions::Sessions::new(sessions::Config::default()));
        let proxy = Proxy::new(sessions.clone(), false, false, false);
        tokio::spawn(proxy.serve(ProxySpec {
            listen: proxy_addr,
            upstream: format!("http://{engine_addr}"),
        }));
        tokio::time::sleep(Duration::from_millis(100)).await;

        for api in [Api::Ollama, Api::Openai] {
            let args = LoadtestArgs {
                url: format!("http://{proxy_addr}"),
                compare: None,
                api,
                model: "m".into(),
                concurrency: 20,
                requests: 2,
                max_tokens: 8,
                prompt: "hi".into(),
                api_key: None,
            };
            let r = measure(&args, &args.url).await.unwrap();
            assert_eq!((r.ok, r.errors), (40, 0), "{api:?}: {:?}", r.first_error);
        }
        let report = sessions.report();
        assert_eq!(report.clients.len(), 1);
        let c = &report.clients[0];
        assert_eq!((c.requests, c.in_flight, c.errors), (80, 0, 0));
        // Ollama reports 8 per request; OpenAI without usage is counted, 8 too.
        assert_eq!(c.completion_tokens, 80 * 8);
    }

    /// An engine behind `--api-key` (vLLM's auth): the proxy passes the
    /// client's bearer token through untouched, so a client with the key is
    /// served and one without it gets the engine's 401.
    #[tokio::test]
    async fn the_proxy_passes_the_engine_key_through() {
        use crate::cli::mock_engine::{router, MockEngineArgs};
        use crate::proxy::{sessions, Proxy, ProxySpec};
        use std::sync::Arc;

        let engine = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let engine_addr = engine.local_addr().unwrap();
        let mock = MockEngineArgs {
            listen: engine_addr,
            tokens: 4,
            token_interval_ms: 1,
            ttft_ms: 1,
            model: "m".into(),
            api_key: Some("secret".into()),
        };
        tokio::spawn(async move { axum::serve(engine, router(mock)).await.unwrap() });

        let proxy_addr = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let sessions = Arc::new(sessions::Sessions::new(sessions::Config::default()));
        tokio::spawn(Proxy::new(sessions, false, false, false).serve(ProxySpec {
            listen: proxy_addr,
            upstream: format!("http://{engine_addr}"),
        }));
        tokio::time::sleep(Duration::from_millis(100)).await;

        let run = |api_key: Option<&str>| LoadtestArgs {
            url: format!("http://{proxy_addr}"),
            compare: None,
            api: Api::Openai,
            model: "m".into(),
            concurrency: 4,
            requests: 2,
            max_tokens: 4,
            prompt: "hi".into(),
            api_key: api_key.map(str::to_string),
        };
        let with_key = run(Some("secret"));
        let r = measure(&with_key, &with_key.url).await.unwrap();
        assert_eq!((r.ok, r.errors), (8, 0), "{:?}", r.first_error);

        for wrong in [None, Some("wrong")] {
            let args = run(wrong);
            let r = measure(&args, &args.url).await.unwrap();
            assert_eq!((r.ok, r.errors), (0, 8), "{wrong:?}");
            assert!(
                r.first_error.as_deref().unwrap_or("").contains("401"),
                "{:?}",
                r.first_error
            );
        }
    }
}
