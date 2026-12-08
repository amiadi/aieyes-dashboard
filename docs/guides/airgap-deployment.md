# Deploying in an air-gapped network

From a source checkout on a connected machine to a hub watching every GPU
host, with client sessions, inside a network with no internet. Each step ends
with a check; do not go on until it passes.

Example layout — substitute your own:

| Role         | Address   | What runs there                                         |
| ------------ | --------- | ------------------------------------------------------- |
| GPU host     | 10.0.0.5  | H200; vLLM in Docker, published on `127.0.0.1:8000`     |
| GPU host     | 10.0.0.6  | 2× RTX 6000 Ada; Ollama in Docker, on `127.0.0.1:11434` |
| Hub          | 10.0.0.10 | any Linux machine the operators' browsers can reach     |

Ports to open between machines: **3333** (each agent ← hub, and browsers → hub),
**11435 / 8001** (clients → session proxies). Engines' own ports can stay
private to their host.

## 1. Build the bundle (connected machine)

The build machine needs:

| Tool | Version | Install |
| --- | --- | --- |
| Node.js + npm | 20.19+, 22.12+ or 24+ (Vite's range) | `nvm install 24` ([nvm](https://github.com/nvm-sh/nvm)) or [NodeSource](https://github.com/nodesource/distributions). Ubuntu's apt `nodejs` is too old. |
| Rust (`cargo`, `rustc`) | the `rust-version` in `Cargo.toml` or newer (1.95 today) | [rustup](https://rustup.rs), then `rustup update stable`. Apt's `cargo` is too old for `Cargo.lock` v4. |
| Docker with BuildKit | only for `--with-docker` | Docker Engine plus `docker-buildx-plugin` from [Docker's apt repository](https://docs.docker.com/engine/install/ubuntu/) |

The script checks all of these first and stops before building anything,
listing every missing or outdated tool with its fix. Run only the check with
`./deploy/airgap/build-bundle.sh --check` (add `--with-docker` to include
Docker). A failed build leaves no partial bundle in `dist/`.

```bash
git clone <your repository> && cd aieyes-dashboard
./deploy/airgap/build-bundle.sh                 # binary + systemd
./deploy/airgap/build-bundle.sh --with-compose  # + docker-compose.yml, compose.env.example
./deploy/airgap/build-bundle.sh --with-docker   # + the Docker image (implies --with-compose)
```

Build on the same Linux distribution release as the servers, or an older
one: the binary uses the system glibc. The result is
`dist/aieyes-dashboard-airgap-<version>-<arch>.tar.gz` and its `.sha256`.

**Check:** the script ends by printing `aieyes-dashboard <version>`.

## 2. Bring it in and unpack (every target machine)

Transfer both files by your approved process, then:

```bash
sha256sum -c aieyes-dashboard-airgap-*.tar.gz.sha256
tar xzf aieyes-dashboard-airgap-*.tar.gz && cd aieyes-dashboard-airgap-*/
sha256sum -c SHA256SUMS
./aieyes-dashboard --version
```

**Check:** every line says `OK`, and the version prints.

## 3. Install the agent on each GPU host

Run on the physical host, not inside an engine container: the agent reads the
GPUs through the NVIDIA driver and finds the engine containers through
`/var/run/docker.sock`.

```bash
sudo ./aieyes-dashboard service install
sudoedit /etc/aieyes-dashboard/config.env
```

In `config.env` on the H200 host:

```bash
AIEYES_DASHBOARD_OFFLINE=1
AIEYES_DASHBOARD_PROXY=0.0.0.0:8001=http://127.0.0.1:8000
```

and on the RTX 6000 Ada host:

```bash
AIEYES_DASHBOARD_OFFLINE=1
AIEYES_DASHBOARD_PROXY=0.0.0.0:11435=http://127.0.0.1:11434
```

A host running both engines lists both pairs, comma-separated. Then:

```bash
sudo systemctl restart aieyes-dashboard
journalctl -u aieyes-dashboard -n 30 --no-pager
```

**Check, on each host:**

```bash
curl -s http://127.0.0.1:3333/healthz                 # ok
curl -s http://127.0.0.1:3333/api/sessions            # {"proxies":[...],"clients":[]}
```

The journal shows `NVML initialized: N GPU(s)`, `Offline mode`, and
`Session proxy listening on ...`. Open `http://<host>:3333` in a browser: the
GPU panels move and each engine container appears.

If the engines are not found: the service user must be in the `docker` group
(the installer adds it when the group exists — restart after adding it by
hand), or name them explicitly with `AIEYES_DASHBOARD_ENGINE` /
`AIEYES_DASHBOARD_ENGINE_URL`.

For exact token counts on vLLM's OpenAI API, add
`--enable-force-include-usage` to the vLLM container's command. Ollama's
counts are always exact.

### vLLM with an API key

If vLLM was started with `--api-key <key>`, it answers `401` on every `/v1/*`
route without that key, and the dashboard cannot read the served model. Give
the agent the same key in `config.env`:

```bash
AIEYES_DASHBOARD_ENGINE=vllm
AIEYES_DASHBOARD_ENGINE_URL=http://127.0.0.1:8000
AIEYES_DASHBOARD_ENGINE_API_KEY=<the vLLM key>
```

Lists are comma-separated and paired by position, so a host with Ollama and a
keyed vLLM uses `ENGINE=ollama,vllm`, `ENGINE_URL=http://127.0.0.1:11434,http://127.0.0.1:8000`
and `ENGINE_API_KEY=,<the vLLM key>`. To use one key for every engine without
its own, auto-detected ones included, set `AIEYES_DASHBOARD_PROVIDER_API_KEY`
instead.

`service install` makes `config.env` readable by root only (mode `600`); systemd
reads it before it starts the service as its own user.

The session proxy needs no key of its own: clients keep sending theirs
(`Authorization: Bearer <key>`) and the proxy passes it to vLLM unchanged,
without storing it. A client without the key gets vLLM's `401`, as before.

**Check:** the vLLM card shows its model name, and the journal has no
`401` lines for `/v1/models`.

### Docker Compose instead of systemd

With a `--with-docker` bundle (or `--with-compose`, if the image already reached
the host another way):

```bash
docker load < aieyes-dashboard-image-*.tar.gz
cp compose.env.example .env && chmod 600 .env
vi .env     # DOCKER_GID, PROXY pairs, and the vLLM key if it has one
docker compose up -d
docker compose logs --tail 30
```

The compose file never pulls or builds (`pull_policy: never`), uses host
networking, so the proxy listens on the host and reaches the published engine
ports, and reads every setting from `.env`; the bundle fills in
`AIEYES_DASHBOARD_IMAGE` with its version. On a hub machine without GPUs,
remove the `deploy:` block. Same checks as above.

## 4. Install the hub

Same install on the hub machine, with this `config.env`:

```bash
AIEYES_DASHBOARD_OFFLINE=1
AIEYES_DASHBOARD_HUB=1
AIEYES_DASHBOARD_HUB_HOSTS=H200=http://10.0.0.5:3333,A6000=http://10.0.0.6:3333
```

The hub may also be one of the GPU hosts: add these lines to that host's
config instead. More hosts can be added later from the UI.

**Check:**

```bash
curl -s http://127.0.0.1:3333/api/hosts
```

lists both hosts. In a browser, `http://10.0.0.10:3333` opens on **All
hosts** with both cards **Online**, their GPUs, engines and models.

## 5. Move the clients to the proxies

Change each client's base URL from the engine's port to the proxy's —
`http://10.0.0.6:11435` instead of `:11434`, `http://10.0.0.5:8001` instead
of `:8000`. Paths, API keys and streaming pass through unchanged. Once every
client has moved, you can republish the engine containers on `127.0.0.1`
only, so the proxy is the only way in.

**Check:** with clients working, the host's **Sessions** page lists each
client machine's IP with requests in flight and tokens per second; the
**Model** switcher lists every loaded model and narrows the table.

**Rollback:** point the clients back at the engine ports. Nothing else
depends on the proxy.

## 6. Live verification

Run the tests in [airgap-load-testing.md](airgap-load-testing.md) — the
mock smoke test on each host, then direct-vs-proxied load at 10, 50 and 115
concurrent clients against the real engines, then the session accounting
check from two client machines. Record the summaries; they are the evidence
that the proxy is fit for the production load.

## Upgrade and removal

Upgrade: build a new bundle, then on each host
`sudo ./aieyes-dashboard service install` from the new bundle and
`sudo systemctl restart aieyes-dashboard`. The configuration in
`/etc/aieyes-dashboard/config.env` and the state in `/var/lib/aieyes-dashboard`
(dashboard layout, retained totals, the hub's host list) are kept.

Remove: `sudo aieyes-dashboard service uninstall` (add `--purge` to delete
`/etc/aieyes-dashboard` too).

## Troubleshooting

| Symptom | Look at |
| --- | --- |
| Hub card **Offline** | Port 3333 from hub to host; `curl http://<host>:3333/healthz` from the hub |
| Hub card **No data** (stale) | Agent overloaded or paused; its journal |
| No GPU panels | `nvidia-smi` on the host; the journal's NVML line |
| Engine missing | `docker ps`; service user in `docker` group |
| Sessions panel says no proxy | `AIEYES_DASHBOARD_PROXY` in the config; journal for `Session proxy listening` |
| Clients get `502` from the proxy | Upstream URL in `AIEYES_DASHBOARD_PROXY`; is the engine up on that port? |
| vLLM card without a model name, `401` in the journal | `AIEYES_DASHBOARD_ENGINE_API_KEY` = vLLM's `--api-key`, paired with its URL |
| Clients get `401` through the proxy | The client's own key; the proxy only passes it on |
| Token figures marked `*` | vLLM without `--enable-force-include-usage` — counts are estimated |
| Page waits on fonts or avatars | `AIEYES_DASHBOARD_OFFLINE=1` missing on that host |
| Bundle build: `SyntaxError: Unexpected token '?'` from `tsc`, after many `npm WARN EBADENGINE` lines | Node.js too old (apt ships v12). Install Node 24 with nvm or NodeSource; the script's preflight now catches this |
| Bundle build: `failed to parse lock file ... lock file version 4 requires -Znext-lockfile-bump` | `cargo` from apt is too old. Install Rust with rustup and put `~/.cargo/bin` first on `PATH`. Do not edit `Cargo.lock` |
| Bundle build: `the --chmod option requires BuildKit` | Docker without BuildKit. Install `docker-buildx-plugin`, or build with `--with-compose` and bring the image another way |
| `dist/` holds a bundle folder but no `.tar.gz` / `.sha256` | Left by a failed run of an older script. Delete it and build again; the current script only moves a finished bundle into `dist/` |
