# Try hub mode on one host

Run the hub next to the agent on the machine from
[single-host-docker.md](single-host-docker.md), to see the **All hosts**
overview, the host tabs and adding hosts before installing a dedicated hub.
The agent keeps running unchanged on port **3333** with its proxy on
**11435**; the hub is a second container on port **3334** that watches the
agent over the network, exactly as it would watch a remote one.

The example host is `192.168.1.159`; substitute your own.

| Container          | Port  | Role                                                     |
| ------------------ | ----- | -------------------------------------------------------- |
| `aieyes-dashboard` | 3333  | agent: GPU, Ollama, sessions; its own UI keeps working   |
| `aieyes-dashboard` | 11435 | session proxy in front of Ollama                         |
| `aieyes-hub`       | 3334  | hub: watches agents, serves **All hosts**                |

## Before you start

The single-host setup runs: `curl http://127.0.0.1:3333/healthz` prints `ok`.
The hub uses the image `docker compose build` already made; nothing to build.

## 1. Configure

In `deploy/docker/.env`, add:

```bash
HUB_PORT=3334
HUB_HOSTS=this-host=http://127.0.0.1:3333
```

Both lines are the defaults and can be left out. `HUB_HOSTS` is a
comma-separated list of `NAME=URL`, where URL is an agent's UI address.

Do **not** set `AIEYES_DASHBOARD_HUB` or `AIEYES_DASHBOARD_HUB_HOSTS` in
`.env`: the agent reads those too, and either one turns the agent into a hub.

## 2. Start

From `deploy/docker`:

```bash
docker compose -f docker-compose.yml -f docker-compose.hub.yml up -d
docker compose -f docker-compose.yml -f docker-compose.hub.yml logs -f aieyes-hub
```

The log shows `Hub mode: watching 1 host(s)` and then
`hub: connected to this-host at ws://127.0.0.1:3333/ws`. The agent container
is left as it was.

If a firewall is active: `sudo ufw allow 3334/tcp`.

## 3. Check

```bash
curl http://192.168.1.159:3334/healthz      # ok
curl -s http://192.168.1.159:3334/api/hosts # [{"id":"this-host",…,"pinned":true}]
```

In a browser, `http://192.168.1.159:3334` opens on **All hosts** with a
**this-host** card marked **Online**. Its tab shows the GPU, Ollama and its
models, and the **Sessions** page once clients use port 11435. The **This
hub** tab is the hub container itself: it is empty on purpose (no GPU, no
Docker socket), so this machine's figures come only through the agent.

`http://192.168.1.159:3333` still opens the agent's own dashboard.

## 4. Add a second host later

On the other machine, install the agent alone (single-host guide, or
[airgap-deployment.md](airgap-deployment.md)) with
`AIEYES_DASHBOARD_BIND=0.0.0.0`, and open port 3333 to this machine. Then
either:

- in the hub UI, **+ Add host** with its name and `http://<ip>:3333`; it is kept
  in the hub's state volume and can be removed from the UI; or
- list it in `.env` and run the `up -d` command again; hosts named there
  cannot be removed from the UI:

  ```bash
  HUB_HOSTS=this-host=http://127.0.0.1:3333,A6000=http://<ip>:3333
  ```

## Stop or remove the hub

```bash
docker compose -f docker-compose.yml -f docker-compose.hub.yml stop aieyes-hub
docker compose -f docker-compose.yml -f docker-compose.hub.yml rm -f aieyes-hub
docker volume rm aieyes-hub-state     # forget hosts added from the UI
```

A plain `docker compose up -d` (without the hub file) keeps managing only the
agent.

## Troubleshooting

| Symptom | Cause / fix |
| --- | --- |
| `curl …:3333/api/hosts` answers instead of "not a hub" | `AIEYES_DASHBOARD_HUB*` set in `.env`; remove it, `up -d` again |
| Card **Offline**, `Connection refused` | Agent not on `127.0.0.1:3333`, or `HUB_HOSTS` has the wrong port |
| Hub restarts, log says `Address already in use` | Something else holds 3334; set another `HUB_PORT` |
| Hub restarts, log starts with `--hub-host:` | A `HUB_HOSTS` entry is not `NAME=http://host:port` (no `https://`) |
| Remote card **Offline** | Port 3333 closed on that host, or its agent binds 127.0.0.1 |
