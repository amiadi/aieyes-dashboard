# Sessions are counted by a pass-through proxy

**Status:** accepted (2026-12)

The operator wants every client of each host, ranked by how hard it loads the
engines, named by the client's source address. Neither engine can say:
Ollama has no metrics endpoint at all and sends a request's token figures
only to the client that made it; vLLM's `/metrics` is aggregated over all
clients and carries no address. No reading of the engines yields a client.

**The agent runs a pass-through proxy in front of each engine, and clients
connect to it.** Each `--proxy LISTEN=UPSTREAM` is a listener that forwards
every request to the engine unchanged and streams the response back as it
arrives. It reads an inference request's JSON body to learn the model, and
reads the response as it passes to learn the token figures. It changes no
byte in either direction, sets no timeout, and buffers nothing but an
inference request body (capped at 64 MiB).

**A session is a source IP.** The engines' APIs have no session, and an API
key is shared by many agents in practice, so the address is the most useful
identity available. Behind another reverse proxy, `--proxy-trust-forwarded`
takes it from `X-Forwarded-For` instead; off by default, because a client
could otherwise claim any address.

**Exact figures when the engine gives them, counted ones otherwise.** Ollama
reports prompt and generated tokens at the end of every request. The OpenAI
API reports usage in a stream only when asked; the proxy does not ask on the
client's behalf, because that adds an event to the client's stream. Without
it, generated tokens are counted one per content chunk — the convention both
engines follow — and the session is flagged `estimated`.

**Sessions ride on the metrics contract.** The agent's snapshot gains a
`sessions` field, so a hub carries them with no change (ADR-0006).

## Considered options

- **Read engine logs.** vLLM can log requests, but without client addresses
  unless its own access log is on, and Ollama's logs do not carry token
  figures. Fragile and engine-specific. Rejected.
- **Packet capture.** Needs privileges, breaks on TLS, and is out of
  proportion. Rejected.
- **An existing gateway (LiteLLM, nginx).** Another service to install and
  run in an air-gapped network, and its accounting would have to be read
  back. The proxy is a few hundred lines in a binary that is there anyway.

## Consequences

- Clients must use the proxy's port. A client that goes straight to the
  engine is invisible to the sessions view, though still in the engine's own
  metrics.
- The proxy is on every request's path. Measured against a mock engine with
  115 concurrent streaming clients, its added time to first token was under
  1 ms at the median — below the run-to-run noise. The real figure on real
  hardware is to be measured with the guide in `docs/guides/`.
