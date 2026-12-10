//! What known clients say about themselves without being instrumented.
//!
//! The `X-AIEyes-*` headers (ADR-0008) are the contract, and always win. A
//! client that does not send them may still send headers of its own that name
//! it, its session, or the session it was started from. This module reads
//! those, and only those that were checked in the client's source code:
//!
//! | Client | Read from | Checked against |
//! | --- | --- | --- |
//! | VS Code (Copilot Chat) | `User-Agent: GitHubCopilotChat/<v>`; `X-Interaction-Type: conversation-subagent` on a sub-agent's request; `x-onbehalf-extension-id` when another extension calls the model through Copilot | vscode-copilot-chat 0.44 and Copilot 0.79 in microsoft/vscode; 0.61 seen on the operator's machines |
//! | opencode 2.x | `User-Agent: opencode/<channel>/<v>/<app>`; `x-opencode-session-id`, `x-opencode-parent-session-id` | opencode 2.2.5 and 2.5.1 `session/model-request.ts`; `opencode/latest/2.2.5/desktop` seen on the operator's machines |
//! | Open WebUI | `X-OpenWebUI-User-Name` / `-User-Id`, sent when its `ENABLE_FORWARD_USER_INFO_HEADERS=true` | open-webui 0.14.0 `utils/headers.py` |
//! | omp (oh-my-pi) | `User-Agent: omp/<v>`; `x-session-id` | oh-my-pi 19.4.11 `inference-headers.ts`; a task sub-agent runs in its own session (`task/executor.ts`) but its requests carry no parent id |
//!
//! Anything else is named by the first product token of its `User-Agent`, as
//! sent. Nothing here is a guess: an absent header leaves the field absent.

use axum::http::HeaderMap;

use super::{label, MAX_LABEL_CHARS};

/// The agent id VS Code's own requests are counted under when it sends no
/// `X-AIEyes-Agent-Id`.
pub const VSCODE_AGENT: &str = "VS Code";
/// What a VS Code sub-agent's id is suffixed with, under its parent.
pub const SUBAGENT_SUFFIX: &str = " · subagent";

/// The client program, from `User-Agent` and client-specific headers.
pub fn client_name(headers: &HeaderMap) -> Option<String> {
    let ua = label(headers, "user-agent");
    if let Some(ua) = &ua {
        if let Some(version) = product_version(ua, "GitHubCopilotChat") {
            return Some(format!("VS Code (Copilot Chat {version})"));
        }
        if let Some(rest) = ua.strip_prefix("opencode/") {
            // opencode/<channel>/<version>/<app>
            let parts: Vec<&str> = rest.split('/').collect();
            let version = parts.get(1).copied().unwrap_or("");
            let app = label(headers, "x-opencode-client")
                .or_else(|| parts.get(2).map(|a| a.to_string()))
                .filter(|a| a != "opencode" && !a.is_empty());
            let mut name = String::from("opencode");
            if !version.is_empty() && version != "unknown" {
                name.push(' ');
                name.push_str(version);
            }
            if let Some(app) = app {
                name.push_str(&format!(" ({app})"));
            }
            return Some(name);
        }
        if let Some(version) = product_version(ua, "omp") {
            return Some(format!("omp {version}"));
        }
    }
    if headers
        .keys()
        .any(|k| k.as_str().starts_with("x-openwebui-"))
    {
        return Some("Open WebUI".into());
    }
    ua.and_then(|ua| ua.split_whitespace().next().map(str::to_string))
        .map(|token| token.chars().take(MAX_LABEL_CHARS).collect())
}

/// `version` when `ua` starts with `product/version`.
fn product_version<'a>(ua: &'a str, product: &str) -> Option<&'a str> {
    let rest = ua.strip_prefix(product)?.strip_prefix('/')?;
    let version = rest.split_whitespace().next().unwrap_or("");
    (!version.is_empty()).then_some(version)
}

/// The agent and its parent, from the headers a known client sends of its
/// own accord. Used only when the request carries no `X-AIEyes-Agent-Id`.
pub fn native_agent(headers: &HeaderMap) -> (Option<String>, Option<String>) {
    // opencode 2.x: one session per conversation; a sub-agent (task) runs in
    // a child session that names its parent.
    if let Some(session) = label(headers, "x-opencode-session-id") {
        let parent = label(headers, "x-opencode-parent-session-id");
        return (Some(session), parent);
    }
    // Open WebUI, with ENABLE_FORWARD_USER_INFO_HEADERS: every request comes
    // from the Open WebUI server, so its users are its agents.
    if let Some(user) = label(headers, "x-openwebui-user-name")
        .map(|n| percent_decode(&n))
        .or_else(|| label(headers, "x-openwebui-user-id"))
    {
        return (Some(user), None);
    }
    // omp and other gateway-aware clients: one id per conversation.
    if let Some(session) = label(headers, "x-session-id") {
        return (Some(session), None);
    }
    // VS Code names no session, so its requests are one agent per machine.
    // Another extension calling a model through Copilot's language model API
    // is named in `x-onbehalf-extension-id` (`<publisher.name>/<version>`):
    // that extension is an agent of its own, under VS Code.
    if label(headers, "user-agent").is_some_and(|ua| ua.starts_with("GitHubCopilotChat/")) {
        if let Some(extension) = label(headers, "x-onbehalf-extension-id") {
            let id = extension
                .split('/')
                .next()
                .unwrap_or(&extension)
                .to_string();
            return (Some(id), Some(VSCODE_AGENT.into()));
        }
        return (Some(VSCODE_AGENT.into()), None);
    }
    (None, None)
}

/// Whether VS Code marked this request as a sub-agent's.
pub fn is_vscode_subagent(headers: &HeaderMap) -> bool {
    label(headers, "x-interaction-type").is_some_and(|t| t == "conversation-subagent")
}

/// Open WebUI percent-encodes a user name that is not plain ASCII. Decoded
/// only when the result is valid UTF-8; otherwise the text stays as sent.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()));
            if let Some(byte) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                v.parse().unwrap(),
            );
        }
        h
    }

    #[test]
    fn vscode_is_named_by_its_user_agent_and_its_sub_agents_are_marked() {
        for version in ["0.61.0", "0.79.0"] {
            let h = headers(&[("user-agent", &format!("GitHubCopilotChat/{version}"))]);
            assert_eq!(
                client_name(&h),
                Some(format!("VS Code (Copilot Chat {version})"))
            );
        }
        let h = headers(&[("user-agent", "GitHubCopilotChat/0.44.0")]);
        assert_eq!(
            client_name(&h).as_deref(),
            Some("VS Code (Copilot Chat 0.44.0)")
        );
        assert_eq!(native_agent(&h), (Some(VSCODE_AGENT.into()), None));
        assert!(!is_vscode_subagent(&h));
        let h = headers(&[
            ("user-agent", "GitHubCopilotChat/0.44.0"),
            ("x-interaction-type", "conversation-subagent"),
        ]);
        assert!(is_vscode_subagent(&h));

        // Another extension using Copilot's language model API.
        let h = headers(&[
            ("user-agent", "GitHubCopilotChat/0.61.0"),
            ("x-onbehalf-extension-id", "acme.reviewer/1.2.3"),
        ]);
        assert_eq!(
            native_agent(&h),
            (Some("acme.reviewer".into()), Some(VSCODE_AGENT.into()))
        );
    }

    #[test]
    fn opencode_sessions_and_their_parents_are_read() {
        let h = headers(&[
            ("user-agent", "opencode/latest/2.5.1/desktop"),
            ("x-opencode-session-id", "ses_child"),
            ("x-opencode-parent-session-id", "ses_root"),
            ("x-session-id", "affinity"),
        ]);
        assert_eq!(client_name(&h).as_deref(), Some("opencode 2.5.1 (desktop)"));
        assert_eq!(
            native_agent(&h),
            (Some("ses_child".into()), Some("ses_root".into()))
        );
        // The User-Agent seen on the operator's opencode desktop.
        let desktop = headers(&[("user-agent", "opencode/latest/2.2.5/desktop")]);
        assert_eq!(
            client_name(&desktop).as_deref(),
            Some("opencode 2.2.5 (desktop)")
        );
        let cli = headers(&[("user-agent", "opencode/beta/3.0.0/cli")]);
        assert_eq!(client_name(&cli).as_deref(), Some("opencode 3.0.0 (cli)"));
        let plain = headers(&[("user-agent", "opencode/unknown/unknown/opencode")]);
        assert_eq!(client_name(&plain).as_deref(), Some("opencode"));
    }

    #[test]
    fn open_webui_users_are_its_agents() {
        let h = headers(&[
            ("user-agent", "Python/3.12 aiohttp/3.13.2"),
            ("x-openwebui-user-name", "%D7%A2%D7%9E%D7%99"),
            ("x-openwebui-user-id", "u-1"),
            ("x-openwebui-chat-id", "c-9"),
        ]);
        assert_eq!(client_name(&h).as_deref(), Some("Open WebUI"));
        assert_eq!(native_agent(&h), (Some("עמי".into()), None));
        let by_id = headers(&[("x-openwebui-user-id", "u-1")]);
        assert_eq!(native_agent(&by_id).0.as_deref(), Some("u-1"));
    }

    #[test]
    fn omp_conversations_are_read_from_the_generic_session_header() {
        let h = headers(&[("user-agent", "omp/19.4.11"), ("x-session-id", "conv-7")]);
        assert_eq!(client_name(&h).as_deref(), Some("omp 19.4.11"));
        assert_eq!(native_agent(&h), (Some("conv-7".into()), None));
    }

    #[test]
    fn an_unknown_client_is_its_user_agent_and_nothing_more() {
        let h = headers(&[("user-agent", "python-requests/2.32.3 extra")]);
        assert_eq!(client_name(&h).as_deref(), Some("python-requests/2.32.3"));
        assert_eq!(native_agent(&h), (None, None));
        assert_eq!(client_name(&HeaderMap::new()), None);
    }

    #[test]
    fn percent_decoding_keeps_text_it_cannot_decode() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("%ff"), "%ff", "not UTF-8: as sent");
    }
}
