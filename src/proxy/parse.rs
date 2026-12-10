//! Reading inference requests and responses as they pass the proxy, without
//! changing a byte of either.
//!
//! Two API families are understood:
//! - Ollama's native API (`/api/generate`, `/api/chat`, `/api/embed`,
//!   `/api/embeddings`): a stream is newline-delimited JSON whose last object
//!   has `done: true` and the request's `prompt_eval_count` and `eval_count`.
//! - The OpenAI-compatible API both Ollama and vLLM serve (`/v1/...`): a
//!   stream is server-sent events, and the engine reports `usage` in the
//!   last event only when asked to (`stream_options.include_usage`, or vLLM's
//!   `--enable-force-include-usage`). Without it, generated tokens are counted
//!   one per content chunk, which is what vLLM and Ollama send.
//! - The OpenAI Responses API (`/v1/responses`) and the Anthropic Messages
//!   API (`/v1/messages`), which vLLM and recent Ollama also serve and which
//!   coding clients (VS Code custom endpoints, opencode, omp) can be set to
//!   use. Streams are server-sent events typed by a `type` field; both report
//!   `input_tokens` / `output_tokens` at the end.
//!
//! Anything else passes through unread.

/// An inference route the proxy accounts for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// Ollama `/api/generate` or `/api/chat`.
    OllamaGenerate,
    /// Ollama `/api/embed` or `/api/embeddings`.
    OllamaEmbed,
    /// OpenAI `/v1/chat/completions` or `/v1/completions`.
    OpenAiGenerate,
    /// OpenAI `/v1/embeddings`.
    OpenAiEmbed,
    /// OpenAI Responses `/v1/responses`.
    OpenAiResponses,
    /// Anthropic Messages `/v1/messages`.
    AnthropicMessages,
}

impl Route {
    /// The route a `POST` to `path` is, if it is one the proxy accounts for.
    pub fn of(method: &axum::http::Method, path: &str) -> Option<Self> {
        if method != axum::http::Method::POST {
            return None;
        }
        // A base URL configured with a trailing slash gives `/v1//chat/...`;
        // the engines accept it, so the proxy must count it too.
        let mut normalized = String::with_capacity(path.len());
        for c in path.chars() {
            if !(c == '/' && normalized.ends_with('/')) {
                normalized.push(c);
            }
        }
        match normalized.trim_end_matches('/') {
            "/api/generate" | "/api/chat" => Some(Self::OllamaGenerate),
            "/api/embed" | "/api/embeddings" => Some(Self::OllamaEmbed),
            "/v1/chat/completions" | "/v1/completions" => Some(Self::OpenAiGenerate),
            "/v1/embeddings" => Some(Self::OpenAiEmbed),
            "/v1/responses" => Some(Self::OpenAiResponses),
            "/v1/messages" => Some(Self::AnthropicMessages),
            _ => None,
        }
    }
}

/// The model a request body names, or `"unknown"`.
pub fn model_of(body: &[u8]) -> String {
    #[derive(serde::Deserialize)]
    struct Named {
        model: Option<String>,
    }
    serde_json::from_slice::<Named>(body)
        .ok()
        .and_then(|n| n.model)
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

/// The longest line the observer holds while waiting for its end. A longer
/// one — a huge non-streamed answer — is dropped unread; the bytes still
/// reach the client.
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

/// What one observed piece of a response held.
#[derive(Debug, Default, PartialEq)]
pub struct Observed {
    /// Content chunks: one generated token each, by the engines' convention.
    pub chunks: u64,
}

/// Watches a response body go by and picks out the token figures.
#[derive(Debug)]
pub struct Observer {
    route: Route,
    line: Vec<u8>,
    overflowed: bool,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
}

impl Observer {
    pub fn new(route: Route) -> Self {
        Self {
            route,
            line: Vec::new(),
            overflowed: false,
            prompt_tokens: None,
            completion_tokens: None,
        }
    }

    /// Reads the next piece of the body.
    pub fn feed(&mut self, bytes: &[u8]) -> Observed {
        let mut observed = Observed::default();
        let mut rest = bytes;
        while let Some(newline) = rest.iter().position(|&b| b == b'\n') {
            let (head, tail) = rest.split_at(newline);
            if !self.overflowed {
                self.line.extend_from_slice(head);
                let line = std::mem::take(&mut self.line);
                self.line_done(&line, &mut observed);
            }
            self.line.clear();
            self.overflowed = false;
            rest = &tail[1..];
        }
        if !self.overflowed {
            if self.line.len() + rest.len() > MAX_LINE_BYTES {
                self.overflowed = true;
                self.line = Vec::new();
            } else {
                self.line.extend_from_slice(rest);
            }
        }
        observed
    }

    /// The body ended: read what is left as a final line.
    pub fn finish(&mut self) -> Observed {
        let mut observed = Observed::default();
        if !self.overflowed && !self.line.is_empty() {
            let line = std::mem::take(&mut self.line);
            self.line_done(&line, &mut observed);
        }
        observed
    }

    fn line_done(&mut self, line: &[u8], observed: &mut Observed) {
        let line = line.trim_ascii();
        if line.is_empty() {
            return;
        }
        let json = match line.strip_prefix(b"data:") {
            Some(data) => data.trim_ascii(),
            None => line,
        };
        if json == b"[DONE]" || !json.starts_with(b"{") {
            return;
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(json) else {
            return;
        };
        match self.route {
            Route::OllamaGenerate | Route::OllamaEmbed => self.ollama(&value, observed),
            Route::OpenAiGenerate | Route::OpenAiEmbed => self.openai(&value, observed),
            Route::OpenAiResponses => self.responses(&value, observed),
            Route::AnthropicMessages => self.messages(&value, observed),
        }
    }

    fn ollama(&mut self, v: &serde_json::Value, observed: &mut Observed) {
        if let Some(n) = v.get("prompt_eval_count").and_then(|n| n.as_u64()) {
            self.prompt_tokens = Some(n);
        }
        if let Some(n) = v.get("eval_count").and_then(|n| n.as_u64()) {
            self.completion_tokens = Some(n);
        }
        let done = v.get("done").and_then(|d| d.as_bool()).unwrap_or(false);
        let content = v
            .get("response")
            .or_else(|| v.get("message").and_then(|m| m.get("content")))
            .and_then(|c| c.as_str())
            .is_some_and(|c| !c.is_empty());
        if content && !done {
            observed.chunks += 1;
        }
    }

    fn openai(&mut self, v: &serde_json::Value, observed: &mut Observed) {
        if let Some(usage) = v.get("usage").filter(|u| u.is_object()) {
            if let Some(n) = usage.get("prompt_tokens").and_then(|n| n.as_u64()) {
                self.prompt_tokens = Some(n);
            }
            if let Some(n) = usage.get("completion_tokens").and_then(|n| n.as_u64()) {
                self.completion_tokens = Some(n);
            }
        }
        let is_chunk = v
            .get("object")
            .and_then(|o| o.as_str())
            .is_some_and(|o| o.ends_with(".chunk") || o == "text_completion");
        if !is_chunk {
            return;
        }
        let has_content = v
            .get("choices")
            .and_then(|c| c.as_array())
            .is_some_and(|choices| {
                choices.iter().any(|c| {
                    let text = c
                        .get("delta")
                        .and_then(|d| d.get("content").or_else(|| d.get("reasoning_content")))
                        .or_else(|| c.get("text"))
                        .and_then(|t| t.as_str());
                    text.is_some_and(|t| !t.is_empty())
                })
            });
        // A non-streamed completion is one object with the whole answer:
        // that is not a chunk, and its usage is the figure.
        let streamed = v.get("object").and_then(|o| o.as_str()) != Some("text_completion")
            || !v.get("usage").is_some_and(|u| u.is_object());
        if has_content && streamed {
            observed.chunks += 1;
        }
    }
}

impl Observer {
    /// The usage object of a Responses API answer: `input_tokens` and
    /// `output_tokens`, at the top of a non-streamed answer or under
    /// `response` in the stream's closing event.
    fn responses(&mut self, v: &serde_json::Value, observed: &mut Observed) {
        let kind = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let usage = v
            .get("usage")
            .or_else(|| v.get("response").and_then(|r| r.get("usage")))
            .filter(|u| u.is_object());
        if let Some(usage) = usage {
            if let Some(n) = usage.get("input_tokens").and_then(|n| n.as_u64()) {
                self.prompt_tokens = Some(n);
            }
            if let Some(n) = usage.get("output_tokens").and_then(|n| n.as_u64()) {
                self.completion_tokens = Some(n);
            }
        }
        let text_delta = matches!(
            kind,
            "response.output_text.delta"
                | "response.reasoning_text.delta"
                | "response.reasoning_summary_text.delta"
        );
        if text_delta
            && v.get("delta")
                .and_then(|d| d.as_str())
                .is_some_and(|d| !d.is_empty())
        {
            observed.chunks += 1;
        }
    }

    /// The Anthropic Messages API: `message_start` carries the input tokens,
    /// each `content_block_delta` with text or thinking is a generated chunk,
    /// and `message_delta` the final output count. A non-streamed answer is
    /// one `message` with its `usage`.
    fn messages(&mut self, v: &serde_json::Value, observed: &mut Observed) {
        let kind = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let usage = match kind {
            "message_start" => v.get("message").and_then(|m| m.get("usage")),
            _ => v.get("usage"),
        }
        .filter(|u| u.is_object());
        if let Some(usage) = usage {
            let input: Vec<u64> = [
                "input_tokens",
                "cache_creation_input_tokens",
                "cache_read_input_tokens",
            ]
            .iter()
            .filter_map(|k| usage.get(*k).and_then(|n| n.as_u64()))
            .collect();
            if !input.is_empty() {
                self.prompt_tokens = Some(input.iter().sum());
            }
            if let Some(n) = usage.get("output_tokens").and_then(|n| n.as_u64()) {
                // `message_start` reports a placeholder output count; the
                // closing `message_delta` (or a non-streamed `message`) the
                // real one.
                if kind != "message_start" {
                    self.completion_tokens = Some(n);
                }
            }
        }
        if kind == "content_block_delta" {
            let delta = v.get("delta");
            let text = delta
                .and_then(|d| d.get("text").or_else(|| d.get("thinking")))
                .and_then(|t| t.as_str());
            if text.is_some_and(|t| !t.is_empty()) {
                observed.chunks += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;

    #[test]
    fn only_inference_posts_are_accounted_for() {
        assert_eq!(
            Route::of(&Method::POST, "/api/chat"),
            Some(Route::OllamaGenerate)
        );
        assert_eq!(
            Route::of(&Method::POST, "/v1/chat/completions/"),
            Some(Route::OpenAiGenerate)
        );
        assert_eq!(
            Route::of(&Method::POST, "/v1/embeddings"),
            Some(Route::OpenAiEmbed)
        );
        assert_eq!(Route::of(&Method::GET, "/api/chat"), None);
        assert_eq!(Route::of(&Method::POST, "/api/pull"), None);
        assert_eq!(Route::of(&Method::GET, "/v1/models"), None);
        assert_eq!(
            Route::of(&Method::POST, "/v1/responses"),
            Some(Route::OpenAiResponses)
        );
        assert_eq!(
            Route::of(&Method::POST, "/v1/messages"),
            Some(Route::AnthropicMessages)
        );
        // A base URL with a trailing slash doubles the separator.
        assert_eq!(
            Route::of(&Method::POST, "/v1//chat/completions"),
            Some(Route::OpenAiGenerate)
        );
        assert_eq!(
            Route::of(&Method::POST, "//api/chat"),
            Some(Route::OllamaGenerate)
        );
    }

    #[test]
    fn the_model_comes_from_the_body() {
        assert_eq!(
            model_of(br#"{"model":"qwen3:32b","stream":true}"#),
            "qwen3:32b"
        );
        assert_eq!(model_of(b"{}"), "unknown");
        assert_eq!(model_of(b"not json"), "unknown");
    }

    #[test]
    fn an_ollama_stream_counts_chunks_and_reads_the_final_figures() {
        let mut o = Observer::new(Route::OllamaGenerate);
        let body = concat!(
            r#"{"model":"m","message":{"role":"assistant","content":"He"},"done":false}"#,
            "\n",
            r#"{"model":"m","message":{"role":"assistant","content":"llo"},"done":false}"#,
            "\n",
            r#"{"model":"m","message":{"role":"assistant","content":""},"done":true,"prompt_eval_count":26,"eval_count":2}"#,
            "\n"
        );
        // Split mid-line to prove lines are reassembled.
        let (a, b) = body.split_at(30);
        let chunks = o.feed(a.as_bytes()).chunks + o.feed(b.as_bytes()).chunks + o.finish().chunks;
        assert_eq!(chunks, 2);
        assert_eq!(o.prompt_tokens, Some(26));
        assert_eq!(o.completion_tokens, Some(2));
    }

    #[test]
    fn a_non_streamed_ollama_answer_is_read_at_the_end() {
        let mut o = Observer::new(Route::OllamaGenerate);
        o.feed(br#"{"model":"m","response":"Hello there","done":true,"prompt_eval_count":5,"#);
        o.feed(br#""eval_count":3}"#);
        assert_eq!(o.finish().chunks, 0);
        assert_eq!(o.prompt_tokens, Some(5));
        assert_eq!(o.completion_tokens, Some(3));
    }

    #[test]
    fn an_openai_stream_counts_content_chunks_and_reads_usage_when_sent() {
        let mut o = Observer::new(Route::OpenAiGenerate);
        let body = concat!(
            "data: {\"object\":\"chat.completion.chunk\",\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n",
            "data: {\"object\":\"chat.completion.chunk\",\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n",
            "data: {\"object\":\"chat.completion.chunk\",\"choices\":[{\"delta\":{\"content\":\"!\"}}]}\n\n",
            "data: {\"object\":\"chat.completion.chunk\",\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n"
        );
        assert_eq!(o.feed(body.as_bytes()).chunks, 2);
        assert_eq!(o.prompt_tokens, Some(12));
        assert_eq!(o.completion_tokens, Some(2));
    }

    #[test]
    fn an_openai_stream_without_usage_leaves_the_figures_unknown() {
        let mut o = Observer::new(Route::OpenAiGenerate);
        let body = "data: {\"object\":\"text_completion\",\"choices\":[{\"text\":\"a\"}],\"usage\":null}\r\n\r\ndata: [DONE]\r\n\r\n";
        assert_eq!(o.feed(body.as_bytes()).chunks, 1);
        assert_eq!(o.completion_tokens, None);
    }

    #[test]
    fn a_non_streamed_openai_answer_reads_usage_and_counts_no_chunk() {
        let mut o = Observer::new(Route::OpenAiGenerate);
        o.feed(br#"{"object":"chat.completion","choices":[{"message":{"content":"Hi"}}],"usage":{"prompt_tokens":9,"completion_tokens":4}}"#);
        assert_eq!(o.finish().chunks, 0);
        assert_eq!(o.prompt_tokens, Some(9));
        assert_eq!(o.completion_tokens, Some(4));

        let mut o = Observer::new(Route::OpenAiGenerate);
        o.feed(br#"{"object":"text_completion","choices":[{"text":"Hi"}],"usage":{"prompt_tokens":1,"completion_tokens":2}}"#);
        assert_eq!(o.finish().chunks, 0);
        assert_eq!(o.completion_tokens, Some(2));
    }

    #[test]
    fn an_oversized_line_is_skipped_without_losing_the_next() {
        let mut o = Observer::new(Route::OllamaGenerate);
        o.feed(&vec![b'x'; MAX_LINE_BYTES + 1]);
        o.feed(b"\n{\"done\":true,\"eval_count\":4}\n");
        assert_eq!(o.completion_tokens, Some(4));
    }

    #[test]
    fn a_responses_stream_counts_text_deltas_and_reads_the_closing_usage() {
        let mut o = Observer::new(Route::OpenAiResponses);
        let body = concat!(
            "event: response.created\n",
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r\",\"usage\":null}}\n\n",
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi\"}\n\n",
            "data: {\"type\":\"response.reasoning_text.delta\",\"delta\":\"hm\"}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":11,\"output_tokens\":3}}}\n\n"
        );
        assert_eq!(o.feed(body.as_bytes()).chunks, 2);
        assert_eq!(o.prompt_tokens, Some(11));
        assert_eq!(o.completion_tokens, Some(3));

        let mut o = Observer::new(Route::OpenAiResponses);
        o.feed(
            br#"{"object":"response","output":[],"usage":{"input_tokens":4,"output_tokens":9}}"#,
        );
        assert_eq!(o.finish().chunks, 0);
        assert_eq!((o.prompt_tokens, o.completion_tokens), (Some(4), Some(9)));
    }

    #[test]
    fn a_messages_stream_counts_text_deltas_and_reads_the_final_output_count() {
        let mut o = Observer::new(Route::AnthropicMessages);
        let body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":20,\"cache_read_input_tokens\":5,\"output_tokens\":1}}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"so\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":7}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        assert_eq!(o.feed(body.as_bytes()).chunks, 2);
        assert_eq!(o.prompt_tokens, Some(25));
        assert_eq!(o.completion_tokens, Some(7));

        let mut o = Observer::new(Route::AnthropicMessages);
        o.feed(br#"{"type":"message","content":[{"type":"text","text":"Hi"}],"usage":{"input_tokens":3,"output_tokens":2}}"#);
        assert_eq!(o.finish().chunks, 0);
        assert_eq!((o.prompt_tokens, o.completion_tokens), (Some(3), Some(2)));
    }
}
