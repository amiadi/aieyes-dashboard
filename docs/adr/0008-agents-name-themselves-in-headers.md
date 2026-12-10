# Agents name themselves in headers

**Status:** accepted (2026-12)

ADR-0007 made a session one source IP. An operator running AI agents that
start sub-agents sees one row per machine, however many agents run on it,
and wants the hierarchy: machine (IP, hostname, OS), agent, sub-agent.

None of that is on the wire. The proxy sees an address and a request body;
an agent and its sub-agent on one machine send byte-identical requests from
the same IP, and nothing in a request names the machine or its OS.

**The client says who it is, in optional headers.** `X-AIEyes-Agent-Id`
names the agent, `X-AIEyes-Parent-Agent-Id` the agent that started it,
`X-AIEyes-Hostname` and `X-AIEyes-OS` the machine. A session is keyed by
(IP, agent id). A request without the headers is keyed by its IP alone, so
plain clients (an IDE, `curl`) look exactly as they did. The hierarchy is
built in the UI from the flat session list; the contract only gains four
nullable fields on `SessionReport`.

**Nothing is inferred.** A label no client sent is null and reads "unknown".
Values are self-reported and unauthenticated: they label load, they grant
nothing. Labels are trimmed and capped at 128 characters, and at most 256
agents are remembered per IP (more fold into the IP's unnamed session), so a
client minting a fresh id per request cannot grow memory without bound.

The headers are forwarded to the engine unchanged, like every other header:
the proxy changes no byte (ADR-0007), and both engines ignore them.

## Considered options

- **The OpenAI `user` body field.** Not sent by Ollama's native API, often
  holds a human user rather than an agent, and has no parent. Rejected, as
  was taking it as a fallback (the operator chose headers only).
- **Reverse DNS for the hostname, `User-Agent` for the OS.** DNS is often
  absent in an air-gapped network, and a `User-Agent` names the HTTP
  library, not the machine. Either would show a guess as a fact. Rejected.
- **W3C `traceparent`.** Names spans, not agents, and few agent frameworks
  send it to an inference endpoint. Rejected.

## Consequences

- Agents must be instrumented to appear by name; the guide is
  `docs/guides/agent-hierarchy.md`, and `--proxy-log-headers` shows what a
  client actually sends.
- A parent is resolved among the agents on the same IP only.

## Amendment: clients that already name themselves

Requiring instrumentation left the clients the operator actually runs
(VS Code, opencode, Open WebUI, omp) as bare IPs, though several already
send headers that name their session or their parent session. When a
request has no `X-AIEyes-Agent-Id`, the proxy now reads those
(`src/proxy/clients.rs`), each checked in the client's source:
`x-opencode-session-id` / `x-opencode-parent-session-id`,
`X-OpenWebUI-User-Name`, `x-session-id`, and VS Code's
`X-Interaction-Type: conversation-subagent`. The client program is named
from its `User-Agent`. This is reading what was sent, not inferring: a
client sending none of these is still its IP. The `X-AIEyes-*` headers
always win.
