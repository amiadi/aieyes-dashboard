# Quick start: one host, everything in Docker

Try the dashboard on a single machine where Ollama already runs in a
container: the dashboard runs as a container too, its UI is reachable from
the whole local network on port **3333**, and clients reach Ollama through the
session proxy on port **11435**. No hub is needed — the agent serves its own
UI. To try hub mode on this same machine, see
[hub-on-one-host.md](hub-on-one-host.md). For several hosts or a network without internet, see
[airgap-deployment.md](airgap-deployment.md).

The example host is `192.168.1.159`; substitute your own.

## Before you start

- Docker with the Compose plugin.
- Internet access for the first build (it compiles from source).
- With an NVIDIA GPU: the NVIDIA Container Toolkit. Without one, delete the
  `deploy:` block from `deploy/docker/docker-compose.yml`, or the container
  will not start.

## 1. Check Ollama's port

```bash
docker ps    # the Ollama container should show …:11434->11434/tcp
```

If 11434 is not published to the host, recreate the Ollama container with
`-p 11434:11434`.

## 2. Get the code and configure

```bash
git clone https://github.com/amiadi/aieyes-dashboard.git
cd aieyes-dashboard/deploy/docker
cp .env.docker.example .env
```

Set or add in `.env`:

```bash
DOCKER_GID=<output of: getent group docker | cut -d: -f3>
AIEYES_DASHBOARD_PORT=3333
AIEYES_DASHBOARD_BIND=0.0.0.0
AIEYES_DASHBOARD_PROXY=0.0.0.0:11435=http://127.0.0.1:11434
```

`BIND=0.0.0.0` makes the UI reachable from every address on the LAN. The
container uses host networking, so it listens on the host's own IP, and the
proxy reaches Ollama on `127.0.0.1:11434`.

## 3. Build and start

```bash
docker compose build          # a few minutes
docker compose up -d
docker compose logs -f
```

## 4. Open the ports (only if a firewall is active)

```bash
sudo ufw allow 3333/tcp     # dashboard UI
sudo ufw allow 11435/tcp    # session proxy in front of Ollama
```

## 5. Check

- From any machine on the LAN: `curl http://192.168.1.159:3333/healthz` → `ok`.
- In a browser: `http://192.168.1.159:3333` shows the GPU, and Ollama with its
  models.
- The agent finds the Ollama container through the Docker socket. If it does
  not appear, add to `.env` and run `docker compose up -d` again:

  ```bash
  AIEYES_DASHBOARD_ENGINE=ollama
  AIEYES_DASHBOARD_ENGINE_URL=http://127.0.0.1:11434
  ```

## 6. Sessions per client IP

The **Sessions** page needs the proxy: Ollama does not say who its clients
are. Point clients at port **11435** instead of 11434:

```bash
curl http://192.168.1.159:11435/api/generate \
  -d '{"model":"<model from ollama list>","prompt":"hi"}'
curl -s http://192.168.1.159:3333/api/sessions    # your client's IP and model
```

## 7. VS Code (Copilot Chat) through the proxy

A custom OpenAI-compatible endpoint in VS Code's model settings:

```json
{
  "name": "Ollama",
  "vendor": "customendpoint",
  "apiType": "chat-completions",
  "models": [
    {
      "id": "qwen3.5:2b-q4_K_M",
      "name": "qwen3.5:2b-q4_K_M",
      "url": "http://192.168.1.159:11435",
      "toolCalling": true,
      "vision": true,
      "maxInputTokens": 128000,
      "maxOutputTokens": 16000
    }
  ]
}
```

`id` is the model name VS Code sends to Ollama and must match `ollama list`
exactly; `name` is only the label shown in VS Code. Then run **Developer:
Reload Window**.

## Troubleshooting

| Symptom | Cause / fix |
| --- | --- |
| VS Code: `400 … "model is required"` | `id` is empty in the VS Code model entry; set it to the Ollama model name |
| UI not reachable from other machines | `AIEYES_DASHBOARD_BIND=0.0.0.0`; firewall port 3333 |
| Clients get `502` from port 11435 | Ollama not published on `127.0.0.1:11434`; check `docker ps` |
| Container exits at start on a machine without a GPU | Remove the `deploy:` block from `docker-compose.yml` |
| Ollama missing from the UI | `DOCKER_GID` wrong; or set `AIEYES_DASHBOARD_ENGINE` / `ENGINE_URL` |
| Sessions page empty | Clients still use 11434 instead of 11435 |
