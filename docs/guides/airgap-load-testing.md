# Testing the hub and the session proxy in an air-gapped network

This guide is for the real servers, inside the network that has no internet.
Everything it uses is in the one `aieyes-dashboard` binary: the agent, the hub,
the session proxy, a mock engine and a load generator. Nothing is downloaded.

The results in the repository were measured against the **mock engine only**,
on a machine with no GPU. Only this guide, run on the real servers, says how
the proxy behaves in front of real Ollama and vLLM under real load.

Example layout used below — substitute your own addresses and ports:

| Host           | Address   | Engines (Docker)                               |
| -------------- | --------- | ---------------------------------------------- |
| `h200`         | 10.0.0.5  | vLLM on `127.0.0.1:8000`                       |
| `a6000`        | 10.0.0.6  | Ollama on `127.0.0.1:11434`                    |
| hub (any host) | 10.0.0.10 | none needed                                    |

## 0. Bring the binary in

Use the bundle from [airgap-deployment.md](airgap-deployment.md) (steps 1–2):
the `aieyes-dashboard` binary in it holds every tool below. On a host where
the agent is installed it is already at `/usr/local/bin/aieyes-dashboard`.

## 1. Find the engines' ports

On each GPU host:

```bash
docker ps --format 'table {{.Names}}\t{{.Image}}\t{{.Ports}}'
```

Note the host port each Ollama/vLLM container publishes. The proxy forwards to
that port. If a container publishes on `0.0.0.0`, clients can still bypass the
proxy; once you have moved them over (step 6) you can republish it on
`127.0.0.1` only, so the proxy is the one way in.

## 2. Smoke test on each server with the mock engine (no GPU, no model)

This proves the binary, the proxy and the ports on that machine before any real
engine is involved.

```bash
aieyes-dashboard mock-engine --listen 127.0.0.1:18000 --tokens 128 \
  --token-interval-ms 20 --ttft-ms 100 &
aieyes-dashboard --port 3999 --state-dir /tmp/sd-smoke \
  --proxy 127.0.0.1:18001=http://127.0.0.1:18000 &
sleep 2
aieyes-dashboard loadtest --url http://127.0.0.1:18000 \
  --compare http://127.0.0.1:18001 --api openai --concurrency 115 --requests 4
curl -s http://127.0.0.1:3999/api/sessions | head -c 600; echo
kill %1 %2
```

**Pass:** `errors 0` on both runs; the `Difference` lines within a few
milliseconds of zero (either sign — the order of runs moves it more than the
proxy does); `/api/sessions` shows one client, `127.0.0.1`, with
`requests: 460` (115 × 4 — only the proxied run passes the proxy).

If your vLLM runs with `--api-key`, also check that the key survives the proxy,
with a keyed mock:

```bash
aieyes-dashboard mock-engine --listen 127.0.0.1:18000 --api-key test-key &
aieyes-dashboard --port 3999 --state-dir /tmp/sd-smoke \
  --proxy 127.0.0.1:18001=http://127.0.0.1:18000 &
sleep 2
aieyes-dashboard loadtest --url http://127.0.0.1:18001 --api openai \
  --concurrency 10 --requests 2 --api-key test-key      # errors 0
aieyes-dashboard loadtest --url http://127.0.0.1:18001 --api openai \
  --concurrency 10 --requests 2                         # every request 401
kill %1 %2
```

Reference from the development machine (4 CPUs, mock engine, 115 clients × 4
requests × 128 tokens): direct vs. proxied TTFT p50 101.7 vs 102.1 ms
(OpenAI API) and 101.5 vs 101.8 ms (Ollama API); no errors; all 460 proxied
requests accounted, token totals exact.

## 3. Run the agent with the proxy in front of the real engines

On `a6000` (Ollama):

```bash
aieyes-dashboard --proxy 0.0.0.0:11435=http://127.0.0.1:11434
```

On `h200` (vLLM):

```bash
aieyes-dashboard --proxy 0.0.0.0:8001=http://127.0.0.1:8000
```

For exact token counts on vLLM's OpenAI API, add
`--enable-force-include-usage` to vLLM's own launch command. Without it, the
proxy counts one token per streamed chunk and marks the figures `estimated`.

For a permanent install use `sudo aieyes-dashboard service install` and put the
flags in the service's config file as `AIEYES_DASHBOARD_PROXY=...`.

## 4. Real load: direct vs. through the proxy

Run from a **client machine on the same network**, not from the GPU host, so
the load generator does not compete with the engine for CPU. Use a model that is
actually loaded, and ramp up rather than starting at full load:

```bash
# Ollama on a6000
for c in 10 50 115; do
  aieyes-dashboard loadtest --api ollama --model <ollama-model> \
    --url http://10.0.0.6:11434 --compare http://10.0.0.6:11435 \
    --concurrency $c --requests 3 --max-tokens 256
done

# vLLM on h200
for c in 10 50 115; do
  aieyes-dashboard loadtest --api openai --model <served-model-name> \
    --url http://10.0.0.5:8000 --compare http://10.0.0.5:8001 \
    --concurrency $c --requests 3 --max-tokens 256
done
```

If the engine needs a key: `--api-key <key>` (or
`AIEYES_DASHBOARD_LOADTEST_API_KEY`). Note that `--url` must reach the engine
directly for the comparison — temporarily, from the client machine, if you
have already locked its port to `127.0.0.1`.

Real engines vary far more between runs than the proxy adds, so run each pair
**three times, swapping `--url` and `--compare`** on the second run, and
compare medians.

**Pass:**

- `errors 0` through the proxy at every concurrency where the direct run also
  had none.
- Proxied TTFT and total time within the run-to-run spread of the direct runs
  (target: under 5 ms added at p50 and p99).
- Streamed chunk counts equal on both sides.

**If it fails:** note the concurrency, both summaries and the first error line;
check `journalctl -u aieyes-dashboard` (or the agent's console) for
`session proxy:` lines; check `ulimit -n` on the GPU host is at least 4096.

## 5. Check the sessions are right

From two different client machines, run a small load at the same time:

```bash
aieyes-dashboard loadtest --api ollama --model <m> \
  --url http://10.0.0.6:11435 --concurrency 5 --requests 20
```

While it runs, on the GPU host:

```bash
curl -s http://127.0.0.1:3333/api/sessions
```

**Pass:** one entry per client machine, `client_ip` matching each machine's
address, `in_flight` around 5 while running and 0 after, `requests` reaching
100 each, the model under `models`, `errors: 0`. For Ollama the token figures
are exact (`estimated: false`).

## 6. Hub

On the hub host:

```bash
aieyes-dashboard --hub \
  --hub-host "H200=http://10.0.0.5:3333" \
  --hub-host "A6000=http://10.0.0.6:3333"
curl -s http://127.0.0.1:3333/api/hosts
```

**Pass:** both hosts listed. Stop one agent (`systemctl stop aieyes-dashboard`
on it): within a few seconds the hub reports it `offline` with the reason;
start it again: back `online` within 30 s.

## 7. Move the clients over

Point each client's base URL at the proxy port (`:11435` for Ollama, `:8001`
for vLLM in this example). Nothing else changes for the client: paths, API
keys and streaming are passed through as-is.

**Rollback:** point clients back at the engine's own port. The proxy keeps no
state a client depends on.
