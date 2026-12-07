//! `aieyes-dashboard mock-engine`: a stand-in inference engine for testing the
//! session proxy where no GPU or model is at hand.
//!
//! It speaks enough of Ollama's API and of the OpenAI-compatible API (the one
//! vLLM serves) for the proxy and the load test: streamed and non-streamed
//! chat and completions, with the token figures each engine reports, at a
//! token rate and time to first token you choose. It generates nothing real.

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use std::sync::Arc;
use std::time::Duration;

#[derive(clap::Args, Debug, Clone)]
pub struct MockEngineArgs {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:18000")]
    pub listen: std::net::SocketAddr,
    /// Tokens per answer when the request does not cap it.
    #[arg(long, default_value_t = 128)]
    pub tokens: u64,
    /// Delay between generated tokens, in milliseconds (20 = 50 tokens/s).
    #[arg(long, default_value_t = 20)]
    pub token_interval_ms: u64,
    /// Delay before the first token, in milliseconds.
    #[arg(long, default_value_t = 100)]
    pub ttft_ms: u64,
    /// Model name reported by the list routes.
    #[arg(long, default_value = "mock-model")]
    pub model: String,
}

pub async fn run(args: MockEngineArgs) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(args.listen).await?;
    eprintln!(
        "mock engine on http://{} — {} tokens, {} ms apart, first after {} ms",
        args.listen, args.tokens, args.token_interval_ms, args.ttft_ms
    );
    axum::serve(listener, router(args)).await
}

pub fn router(args: MockEngineArgs) -> Router {
    let state = Arc::new(args);
    Router::new()
        .route("/api/chat", post(ollama))
        .route("/api/generate", post(ollama))
        .route("/v1/chat/completions", post(openai))
        .route("/v1/completions", post(openai))
        .route(
            "/api/version",
            get(|| async { r#"{"version":"0.0.0-mock"}"# }),
        )
        .route("/api/tags", get(tags))
        .route("/api/ps", get(tags))
        .route("/v1/models", get(models))
        .route("/health", get(|| async { "" }))
        .with_state(state)
}

async fn tags(State(a): State<Arc<MockEngineArgs>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({"models": [{"name": a.model, "model": a.model, "size": 0}]}))
}

async fn models(State(a): State<Arc<MockEngineArgs>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({"object": "list", "data": [{"id": a.model, "object": "model"}]}))
}

struct Ask {
    model: String,
    stream: bool,
    tokens: u64,
    include_usage: bool,
    chat: bool,
}

fn ask(a: &MockEngineArgs, body: &[u8], default_stream: bool, chat: bool) -> Option<Ask> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let cap = v
        .get("max_tokens")
        .or_else(|| v.get("max_completion_tokens"))
        .or_else(|| v.get("options").and_then(|o| o.get("num_predict")))
        .and_then(|n| n.as_u64());
    Some(Ask {
        model: v
            .get("model")
            .and_then(|m| m.as_str())
            .unwrap_or("mock-model")
            .to_string(),
        stream: v
            .get("stream")
            .and_then(|s| s.as_bool())
            .unwrap_or(default_stream),
        tokens: cap.unwrap_or(a.tokens).min(a.tokens.max(1) * 64),
        include_usage: v
            .get("stream_options")
            .and_then(|o| o.get("include_usage"))
            .and_then(|i| i.as_bool())
            .unwrap_or(false),
        chat,
    })
}

/// Waits the time to first token, then yields `n` items a token interval apart.
fn paced(a: &MockEngineArgs, n: u64) -> impl futures_util::Stream<Item = u64> + Send + 'static {
    let ttft = Duration::from_millis(a.ttft_ms);
    let gap = Duration::from_millis(a.token_interval_ms);
    futures_util::stream::iter(0..n).then(move |i| async move {
        tokio::time::sleep(if i == 0 { ttft } else { gap }).await;
        i
    })
}

const PROMPT_TOKENS: u64 = 32;

async fn ollama(
    State(a): State<Arc<MockEngineArgs>>,
    uri: axum::http::Uri,
    body: Bytes,
) -> Response {
    let chat = uri.path().ends_with("/chat");
    let Some(ask) = ask(&a, &body, true, chat) else {
        return (StatusCode::BAD_REQUEST, r#"{"error":"invalid JSON"}"#).into_response();
    };
    let piece = |text: &str, done: bool, ask: &Ask| {
        let mut v = if ask.chat {
            serde_json::json!({"model": ask.model, "message": {"role": "assistant", "content": text}, "done": done})
        } else {
            serde_json::json!({"model": ask.model, "response": text, "done": done})
        };
        if done {
            v["prompt_eval_count"] = PROMPT_TOKENS.into();
            v["eval_count"] = ask.tokens.into();
            v["done_reason"] = "stop".into();
        }
        v
    };
    if !ask.stream {
        paced(&a, ask.tokens).for_each(|_| async {}).await;
        let text = "tok ".repeat(ask.tokens as usize);
        return Json(piece(&text, true, &ask)).into_response();
    }
    let n = ask.tokens;
    let ask = Arc::new(ask);
    let tokens = {
        let ask = ask.clone();
        paced(&a, n).map(move |_| piece("tok ", false, &ask))
    };
    let last = futures_util::stream::once(async move { piece("", true, &ask) });
    let lines = tokens
        .chain(last)
        .map(|v| Ok::<_, std::io::Error>(Bytes::from(format!("{v}\n"))));
    Response::builder()
        .header("content-type", "application/x-ndjson")
        .body(Body::from_stream(lines))
        .unwrap()
}

async fn openai(
    State(a): State<Arc<MockEngineArgs>>,
    uri: axum::http::Uri,
    body: Bytes,
) -> Response {
    let chat = uri.path().ends_with("/chat/completions");
    let Some(ask) = ask(&a, &body, false, chat) else {
        return (StatusCode::BAD_REQUEST, r#"{"error":"invalid JSON"}"#).into_response();
    };
    let usage = serde_json::json!({
        "prompt_tokens": PROMPT_TOKENS,
        "completion_tokens": ask.tokens,
        "total_tokens": PROMPT_TOKENS + ask.tokens,
    });
    if !ask.stream {
        paced(&a, ask.tokens).for_each(|_| async {}).await;
        let text = "tok ".repeat(ask.tokens as usize);
        let v = if ask.chat {
            serde_json::json!({"object": "chat.completion", "model": ask.model,
                "choices": [{"index": 0, "message": {"role": "assistant", "content": text}, "finish_reason": "stop"}],
                "usage": usage})
        } else {
            serde_json::json!({"object": "text_completion", "model": ask.model,
                "choices": [{"index": 0, "text": text, "finish_reason": "stop"}], "usage": usage})
        };
        return Json(v).into_response();
    }
    let chunk = |text: &str, chat: bool, model: &str| {
        if chat {
            serde_json::json!({"object": "chat.completion.chunk", "model": model,
                "choices": [{"index": 0, "delta": {"content": text}, "finish_reason": null}]})
        } else {
            serde_json::json!({"object": "text_completion", "model": model,
                "choices": [{"index": 0, "text": text, "finish_reason": null}]})
        }
    };
    let (chat, model, include_usage) = (ask.chat, ask.model.clone(), ask.include_usage);
    let tokens = paced(&a, ask.tokens).map(move |_| chunk("tok ", chat, &model));
    let model = ask.model.clone();
    let tail = futures_util::stream::iter(include_usage.then(|| {
        serde_json::json!({"object": if chat { "chat.completion.chunk" } else { "text_completion" },
                    "model": model, "choices": [], "usage": usage})
    }));
    let events = tokens
        .chain(tail)
        .map(|v| format!("data: {v}\n\n"))
        .chain(futures_util::stream::once(async {
            "data: [DONE]\n\n".to_string()
        }))
        .map(|s| Ok::<_, std::io::Error>(Bytes::from(s)));
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(events))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn spawn() -> String {
        let args = MockEngineArgs {
            listen: "127.0.0.1:0".parse().unwrap(),
            tokens: 4,
            token_interval_ms: 1,
            ttft_ms: 1,
            model: "m".into(),
        };
        let listener = tokio::net::TcpListener::bind(args.listen).await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router(args)).await.unwrap() });
        format!("http://{addr}")
    }

    fn http() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    #[tokio::test]
    async fn the_mock_streams_what_the_proxy_reads() {
        use crate::proxy::parse::{Observer, Route};
        let base = spawn().await;
        let cases = [
            (
                "/api/chat",
                r#"{"model":"m"}"#,
                Route::OllamaGenerate,
                Some(4),
            ),
            (
                "/api/generate",
                r#"{"model":"m","stream":false}"#,
                Route::OllamaGenerate,
                Some(4),
            ),
            (
                "/v1/chat/completions",
                r#"{"model":"m","stream":true}"#,
                Route::OpenAiGenerate,
                None,
            ),
            (
                "/v1/completions",
                r#"{"model":"m","stream":true,"max_tokens":2,"stream_options":{"include_usage":true}}"#,
                Route::OpenAiGenerate,
                Some(2),
            ),
            (
                "/v1/chat/completions",
                r#"{"model":"m"}"#,
                Route::OpenAiGenerate,
                Some(4),
            ),
        ];
        for (path, body, route, expected) in cases {
            let text = http()
                .post(format!("{base}{path}"))
                .body(body)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            let mut o = Observer::new(route);
            let chunks = o.feed(text.as_bytes()).chunks + o.finish().chunks;
            assert_eq!(o.completion_tokens, expected, "{path} {body}");
            if expected.is_none() {
                assert_eq!(chunks, 4, "{path} {body}");
            }
        }
    }
}
