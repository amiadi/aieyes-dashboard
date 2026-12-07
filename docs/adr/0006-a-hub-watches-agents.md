# A hub watches agents

**Status:** accepted (2026-12)

The dashboard watched one host: the machine it ran on. Its hardware figures
come from NVML and `/proc` on that machine, and its engines are found by
scanning that machine's processes and Docker daemon. An operator with several
GPU hosts — Ollama on one, vLLM on another — had one dashboard per host and no
view of all of them.

**Every host runs the ordinary dashboard, unchanged, as its agent.** It runs on
the physical host, not in an engine container, because that is where the GPUs
and the Docker socket are. One agent sees every engine container on its host.

**A hub is a dashboard started with `--hub`.** It subscribes to each agent's
`/ws` — the same stream a browser reads — keeps the latest message of each, and
broadcasts all of them together on `/ws/hub` once per poll interval. The hub
does not parse what an agent sends beyond checking that it is JSON, so the
metrics contract stays the one contract, and a hub and its agents only need to
agree on it.

**Hosts are a list the operator owns.** Hosts named on the command line are
pinned. Hosts added through `/api/hosts` are stored in the state directory, last
write wins, like the dashboard configuration (ADR-0003). There is no limit on
their number.

## Considered options

- **Remote collection from the hub** (point `--engine-url` at remote engines).
  Already possible for engine metrics, but gives no GPU, CPU or memory figures
  for remote hosts, and no Docker-based discovery there. Rejected as the main
  path.
- **A separate agent binary or protocol.** More to build and keep in step with
  the metrics contract, for no figure the existing stream lacks. Rejected.
- **Browsers connect to every agent directly.** Needs every agent reachable
  from every browser, and cross-origin WebSockets the dashboard refuses on
  purpose. Rejected.

## Consequences

- A host's figures reach a hub browser one hub tick later than the agent's own
  page shows them: at most one poll interval.
- `/api/hosts` is unauthenticated, as the configuration API is. The hub belongs
  on a private network.
- The hub carries no TLS stack; agents are reached over plain HTTP.
