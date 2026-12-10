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
