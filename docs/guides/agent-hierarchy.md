# Agents and sub-agents: instrumenting a client

The **Agents** page shows who is loading a host as a hierarchy:

1. **Client machine**: IP address, hostname, operating system, and how many
   agents and sub-agents run on it.
2. **Agent**: whether it uses sub-agents, and the same figures as the
   Sessions page (in flight, tokens/s, TTFT, requests, generated tokens,
   errors, models).
3. **Sub-agent**: listed under the agent that started it, at any depth.

The session proxy sees only a source IP. On its own it cannot tell an agent
from its sub-agents on the same machine, and it cannot read a hostname or an
OS. The client has to say who it is, in four optional HTTP headers sent with
each inference request **through the proxy port** (for example `:11435` for
Ollama or `:8001` for vLLM). The proxy reads them and passes them on to the
engine unchanged. Both engines ignore headers they don't know.

## The headers

| Header | Who sends it | Value |
| --- | --- | --- |
| `X-AIEyes-Agent-Id` | every agent and sub-agent | A stable name for this agent, such as `planner` or `coder-1` |
| `X-AIEyes-Parent-Agent-Id` | sub-agents only | The `X-AIEyes-Agent-Id` of the agent that started it |
| `X-AIEyes-Hostname` | optional, any agent | The client machine's name |
| `X-AIEyes-OS` | optional, any agent | The client machine's OS, such as `Ubuntu 24.04` or `Windows 11` |

Rules the proxy applies:

- **No header, no change.** A client that sends none (VS Code, a plain
  `curl`) is shown by its IP alone, exactly as on the Sessions page. On the
  Agents page it appears as an "Unnamed (no agent header)" row under its
  machine.
- **Nothing is guessed.** A hostname or OS that no client on that IP sent
  reads `unknown`. The proxy does no reverse DNS and no fingerprinting.
- `X-AIEyes-Parent-Agent-Id` counts only together with
  `X-AIEyes-Agent-Id`, and is ignored if it names the agent itself.
- A parent is looked up among the agents **on the same IP**. A sub-agent on
  a different machine from its parent shows as a top-level agent there.
- A parent that never sends requests of its own (a pure orchestrator) still
  appears, marked "no own requests", with its sub-agents under it.
- Values are trimmed, stripped of control characters and cut at 128
  characters. UTF-8 is accepted, so Hebrew names work.
- **Use stable ids.** Reuse the same id for the same agent across requests.
  A new random id per request would make every request a new agent. The proxy
  keeps at most 256 agents per IP, and counts the rest on that IP's unnamed
  row.
- The headers are labels the client reports about itself. They are not
  authentication, and any client can send any value.

Hostname and OS only need to be sent by one agent on the machine, but sending
them from every agent costs nothing.

## Examples

All examples point at the proxy port, not the engine's own port.

### curl

```bash
curl http://H200:8001/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -H "Authorization: Bearer $VLLM_API_KEY" \
  -H 'X-AIEyes-Agent-Id: planner' \
  -H "X-AIEyes-Hostname: $(hostname)" \
  -H "X-AIEyes-OS: $(. /etc/os-release && echo "$PRETTY_NAME")" \
  -d '{"model":"Qwen/Qwen3-32B","messages":[{"role":"user","content":"hi"}]}'
```

### Python, OpenAI SDK (vLLM or Ollama's `/v1`)

```python
import platform, socket
from openai import OpenAI

MACHINE = {
    "X-AIEyes-Hostname": socket.gethostname(),
    "X-AIEyes-OS": f"{platform.system()} {platform.release()}",
}

def client_for(agent_id: str, parent_id: str | None = None) -> OpenAI:
    headers = {**MACHINE, "X-AIEyes-Agent-Id": agent_id}
    if parent_id:
        headers["X-AIEyes-Parent-Agent-Id"] = parent_id
    return OpenAI(
        base_url="http://H200:8001/v1",
        api_key="...",
        default_headers=headers,
    )

planner = client_for("planner")
coder = client_for("coder", parent_id="planner")      # sub-agent
tester = client_for("tester", parent_id="coder")      # sub-sub-agent
```

A single request can also carry them with `extra_headers={...}` on
`client.chat.completions.create(...)`.

### Python, Ollama client

```python
from ollama import Client

coder = Client(
    host="http://Z8:11435",
    headers={"X-AIEyes-Agent-Id": "coder", "X-AIEyes-Parent-Agent-Id": "planner"},
)
coder.chat(model="llama3:8b", messages=[{"role": "user", "content": "hi"}])
```

### LangChain

`ChatOpenAI(base_url=..., default_headers={...})` takes the same headers as
the OpenAI SDK above.

### Node / TypeScript, OpenAI SDK

```ts
import OpenAI from 'openai'
import os from 'node:os'

const coder = new OpenAI({
  baseURL: 'http://H200:8001/v1',
  apiKey: process.env.VLLM_API_KEY,
  defaultHeaders: {
    'X-AIEyes-Agent-Id': 'coder',
    'X-AIEyes-Parent-Agent-Id': 'planner',
    'X-AIEyes-Hostname': os.hostname(),
    'X-AIEyes-OS': `${os.type()} ${os.release()}`,
  },
})
```

## Clients that are recognised without instrumenting

Some clients already send headers that name themselves or their sessions.
When a request carries **no** `X-AIEyes-Agent-Id`, the proxy reads those
instead. Each row below was checked in the client's source code, at the
version named. A client can change what it sends in any release, so confirm
on your own machines with the header log described further down.

| Client (version checked) | What the proxy reads | What you see without any setup |
| --- | --- | --- |
| VS Code, Copilot Chat custom endpoint (source 0.44 and 0.79; `GitHubCopilotChat/0.61.0` seen in the lab) | `User-Agent: GitHubCopilotChat/<v>`; `X-Interaction-Type: conversation-subagent` | Agent **VS Code**, with **VS Code · subagent** under it. Sub-agents are one combined row: VS Code does not name them one by one. |
| opencode / opencode desktop (source 2.2.5 and 2.5.1; `opencode/latest/2.2.5/desktop` seen in the lab) | `User-Agent: opencode/<channel>/<v>/<app>`; `x-opencode-session-id`; `x-opencode-parent-session-id` | One agent per opencode session. A sub-agent (task) session sits under the session that started it, automatically. |
| Open WebUI (0.14.0) | `X-OpenWebUI-User-Name` / `X-OpenWebUI-User-Id`, sent only with `ENABLE_FORWARD_USER_INFO_HEADERS=true` | One agent per Open WebUI user, all under the Open WebUI server's IP. |
| omp / oh-my-pi (19.4.11) | `User-Agent: omp/<v>`; `x-session-id` | One agent per omp conversation. Task sub-agents are agents of their own, but at the top level: omp sends no parent id. |
| anything else | the first token of `User-Agent`, e.g. `python-requests/2.32.3` | The client name only; the IP row as before. |

The `User-Agent` is matched by its prefix (`GitHubCopilotChat/`,
`opencode/`, `omp/`), so newer versions keep matching. For opencode the
version and the surface (`desktop`, `cli`) are read from it and shown, e.g.
`opencode 2.2.5 (desktop)`. The client name is shown beside each agent and on
the machine row. None of
these clients sends a hostname or an OS, so those read `unknown` until you
add the headers below.

**Do not set `X-AIEyes-Agent-Id` in opencode's or omp's config.** A fixed id
there overrides their per-session ids, and every session collapses into one
agent. Add only `X-AIEyes-Hostname` and `X-AIEyes-OS`.

### VS Code

Use the **Custom Endpoint** provider (Chat: Manage Language Models → Add
Models → Custom Endpoint), pointed at the proxy port. Each model in
`chatLanguageModels.json` takes a `requestHeaders` object. The values are
fixed text, so type the machine's name in:

```json
{
  "id": "qwen3-coder:30b",
  "name": "Qwen3 Coder (Z8)",
  "url": "http://Z8:11435/v1/chat/completions",
  "toolCalling": true,
  "vision": false,
  "maxInputTokens": 32000,
  "maxOutputTokens": 8000,
  "requestHeaders": {
    "X-AIEyes-Agent-Id": "vscode-ami",
    "X-AIEyes-Hostname": "ami-laptop",
    "X-AIEyes-OS": "Windows 11"
  }
}
```

Here `X-AIEyes-Agent-Id` is safe, because VS Code has no per-session id to
lose; sub-agents then show as **vscode-ami · subagent** under
**vscode-ami**. VS Code ignores `X-Forwarded-For` and some other headers in
`requestHeaders`, but not the `X-AIEyes-*` ones.

When another VS Code extension calls a model through Copilot's language
model API, VS Code adds `x-onbehalf-extension-id: <publisher.name>/<version>`.
That extension then shows as its own agent under **VS Code**.

What VS Code's other headers mean, from the Copilot Chat source and seen on a
lab machine (`GitHubCopilotChat/0.61.0`):

| Header | Meaning | Used |
| --- | --- | --- |
| `x-interaction-type` | `conversation-agent`, `conversation-subagent`, `conversation-compaction`, `conversation-background`, … | Yes: `conversation-subagent` makes the sub-agent row |
| `x-onbehalf-extension-id` | the extension calling through Copilot | Yes: that extension is an agent |
| `x-interaction-id` | a new id per message the user sends; a sub-agent's requests share their turn's id. One value per VS Code window, so parallel chats overwrite it (the source calls it approximate) | No: it would add a row per message, not per agent |
| `x-agent-task-id`, `x-request-id` | a new id per request | No |
| `x-initiator` | `user` for the request answering the user, `agent` for the follow-up requests of a tool loop | No: both belong to the same agent |
| `openai-intent` | where the request came from (panel, agent mode, inline, …) | No |
| `x-github-api-version`, `x-vscode-user-agent-library-version` | protocol versions | No |

Not possible: telling one VS Code sub-agent from another, or one chat from
another. No header carries a sub-agent or chat id; the sub-agent invocation
id VS Code has internally is not sent.

Not checked: the official **Ollama** extension for VS Code (which replaces the
built-in Ollama provider). Its headers are unknown; use Custom Endpoint with
Ollama's `/v1/chat/completions` through the proxy instead, or check it with
the header log.

### opencode (CLI and desktop, 2.x)

Headers go in the provider's `options` in `opencode.json`: the global
`~/.config/opencode/opencode.json` (on Windows `C:\Users\<you>\.config\opencode\opencode.json`)
or a project's own `opencode.json`, which wins. CLI and desktop read the same
files. `{env:NAME}` is replaced with an environment variable (an unset one
becomes empty, which the proxy ignores). Checked against the opencode 2.2.5
source, which still reads this `provider` layout:

```jsonc
{
  "$schema": "https://opencode.ai/config.json",
  "provider": {
    "z8-ollama": {
      "npm": "@ai-sdk/openai-compatible",
      "name": "Z8 Ollama",
      "options": {
        "baseURL": "http://Z8:11435/v1",
        // "apiKey": "{env:VLLM_API_KEY}",  // for a vLLM that needs a key
        "headers": {
          "X-AIEyes-Hostname": "{env:AIEYES_HOSTNAME}",
          "X-AIEyes-OS": "{env:AIEYES_OS}"
        }
      },
      "models": {
        "qwen3-coder:30b": { "name": "Qwen3 Coder" }
      }
    }
  }
}
```

opencode reads the variables when it starts, so restart it after setting them:

- Linux, CLI: in `~/.bashrc`, `export AIEYES_HOSTNAME=$(hostname)` and
  `export AIEYES_OS="Ubuntu 24.04"` (most shells set `HOSTNAME` without
  exporting it).
- Linux, desktop app started from the menu: it does not read `~/.bashrc`. Put
  `AIEYES_HOSTNAME=<name>` and `AIEYES_OS=<os>` in
  `~/.config/environment.d/aieyes.conf` and log in again.
- Windows: `{env:COMPUTERNAME}` works as is; `setx AIEYES_OS "Windows 11"` for the OS.
- macOS: `launchctl setenv AIEYES_HOSTNAME $(hostname -s)`.

Agents and sub-agents need no setup. Session ids are long (`ses_…`); hover a
row for the full id.

### Open WebUI

All Open WebUI traffic comes from the Open WebUI server, so without setup it
is one row. To split it by user, start Open WebUI with
`ENABLE_FORWARD_USER_INFO_HEADERS=true`. Each user is then an agent. Open WebUI
also sends the user's email and role in these headers; the proxy does not
keep them, but the header log prints them.

Each connection also takes custom headers, with placeholders filled per
request (`{{USER_NAME}}`, `{{USER_ID}}`, `{{CHAT_ID}}`, `{{USER_IP}}` and
more). Two useful ones:

```json
{
  "X-AIEyes-Hostname": "open-webui",
  "X-Forwarded-For": "{{USER_IP}}"
}
```

`X-Forwarded-For: {{USER_IP}}` (Open WebUI 0.13.1 or later) gives each user's
browser address, so each user appears as their own machine. It only counts
when the agent runs with `--proxy-trust-forwarded`, which then trusts that
header from every client of the proxy, so any client can claim any address.
Use it only on a network where you accept that.

Not possible: the user's hostname or OS. A browser does not send them.
Splitting by chat is possible (`"X-AIEyes-Agent-Id": "{{CHAT_ID}}"`) but not
recommended: every chat becomes an agent, and the proxy keeps at most 256 per
IP.

### omp (oh-my-pi)

Headers go on the provider in `~/.omp/agent/models.yml`. A value starting
with `!` is a command whose output is used:

```yaml
providers:
   z8:
      baseUrl: http://Z8:11435/v1
      api: openai-completions
      headers:
         X-AIEyes-Hostname: "!hostname"
         X-AIEyes-OS: "!uname -sr"
```

Each conversation is an agent through `x-session-id`. In omp's source, a task
sub-agent runs in a session of its own, so it gets its own `x-session-id` and
its own row. Its requests carry nothing that names the parent conversation,
so it shows at the top level, beside its parent, not under it. Headers set in
`models.yml` are the same for the parent and its sub-agents, so they cannot
add the link either. (omp's `parentSessionId` exists, but only on side
requests such as `/btw`, which it folds into the parent's `x-session-id`.)
This was read from the code, not observed: confirm with the header log.

### Any other agent or framework

Use the headers in [The headers](#the-headers) above. That is the contract,
and it works with any client that can add HTTP headers.

## Filling in the hostname automatically

### On the client: which configs can read the machine's name

| Client | Can `X-AIEyes-Hostname` read the machine's name? |
| --- | --- |
| VS Code `requestHeaders` | No. The only substitution in a header value is `${apiKey}` (checked in the Copilot source); type the name in. |
| opencode | Yes, from an environment variable: `"{env:AIEYES_HOSTNAME}"`. |
| omp | Yes, from a command: `"!hostname"`. |
| Open WebUI | No: its placeholders are about the user and chat, and a browser sends no hostname. |
| Your own code | Yes: `socket.gethostname()`, `os.hostname()`, … (see the examples above). |

### On the server: reverse DNS (`--proxy-resolve-hostnames`)

With `AIEYES_DASHBOARD_PROXY_RESOLVE_HOSTNAMES=1` (or `--proxy-resolve-hostnames`),
the agent asks its own host's resolver for the name of each client address
that sent no `X-AIEyes-Hostname`. This needs no client setup. The machine row
then shows that name marked **(DNS)**; a hostname a client sends always wins.

- It uses the host's normal lookup order: `/etc/hosts` first, then DNS as
  `/etc/nsswitch.conf` says. In an air-gapped lab, either a local DNS server
  with reverse (PTR) records, or lines like `10.0.0.31 ami-laptop` in the
  agent host's `/etc/hosts`, are enough. With the agent in Docker (host
  networking), the container's own `/etc/hosts` and resolver are used, so add
  names with `extra_hosts:` in the compose file or rely on the DNS server.
- An address with no name stays `unknown`. Nothing is guessed.
- Lookups never slow a request: they run in the background, at most one per
  address at a time, give up after 2 seconds, and are cached for 10 minutes
  (5 minutes when there was no name). With no resolver at all, the cost is one
  failed lookup per client address every 5 minutes.
- The name is the address's name, so behind NAT or a shared gateway every
  client gets the gateway's name. Use the header there.

## Checking what a client actually sends

### The proxy's header log

Start the agent with `--proxy-log-headers`, or set
`AIEYES_DASHBOARD_PROXY_LOG_HEADERS=1` in its config (`.env` for Docker
Compose, `/etc/aieyes-dashboard/config.env` for the host service), and
restart it. Each request through the proxy then logs one line:

```
session proxy request from 10.0.0.31 POST /v1/chat/completions: content-type: application/json | authorization: <redacted> | x-aieyes-agent-id: coder | x-aieyes-parent-agent-id: planner | user-agent: OpenAI/Python 1.x
```

Read it with `docker logs -f aieyes-dashboard` (Docker) or
`journalctl -u aieyes-dashboard -f` (host service). Credentials are never
printed: `Authorization`, `Proxy-Authorization`, cookies, and any header
whose name contains `key`, `token`, `secret`, `password` or `auth` show as
`<redacted>`. It writes one line per request, so turn it off again once you
have checked.

### Without changing the dashboard

- On the host, capture what arrives at the proxy port (replace 11435 with
  yours). The `grep` leaves out `Authorization` on purpose:

  ```bash
  sudo tcpdump -i any -A -s 0 'tcp dst port 11435' | grep -i -E '^(x-|user-agent|host:)'
  ```

- Or run a fake endpoint with `nc -l 9999` (some versions need
  `nc -l -p 9999`), point one agent at `http://<host>:9999`, and send a
  request. The whole raw request, headers included, is printed. The request
  itself then fails, which is expected.

## Where the page is

A fresh install, or a dashboard reset to the preset, has an **Agents** tab
beside Overview and Sessions. A dashboard you saved before this version keeps
its own pages: add it from **Pages → New page → Agents layout**, or add the
**Client Agents** panel to any page in Edit layout.

The model switcher narrows the page to one model, as on the Sessions page.
**Active only** hides machines with nothing in flight and no request within
the idle time (60 s by default). Click a machine to collapse it, and the
arrow beside an agent to hide its sub-agents.

## Behind another proxy or load balancer

The headers travel through any proxy that forwards headers, which nearly all
do. What matters is the order: clients → AIEyes session proxy → your load
balancer → engines. If the AIEyes proxy sits behind your load balancer, every
client shows your balancer's IP unless the balancer sets `X-Forwarded-For`
and the agent runs with `--proxy-trust-forwarded`.
