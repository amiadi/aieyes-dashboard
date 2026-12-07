# aieyes-dashboard — air-gapped bundle

Everything needed to run the dashboard on hosts with no internet access:

| File                         | What it is                                               |
| ---------------------------- | -------------------------------------------------------- |
| `aieyes-dashboard`            | The single binary: agent, hub, session proxy, test tools |
| `config.env.example`         | Every setting, commented                                 |
| `SHA256SUMS`                 | Checksums of every file in the bundle                    |
| `docs/airgap-deployment.md`  | Step-by-step install, configuration and live checks      |
| `docs/airgap-load-testing.md`| Load and proxy tests on the real servers                 |
| `aieyes-dashboard-image-*.tar.gz`, `docker-compose.yml` | Only in a `--with-docker` bundle |

## Quick start (each GPU host)

```bash
sha256sum -c SHA256SUMS
sudo ./aieyes-dashboard service install       # installs /usr/local/bin + systemd unit
sudoedit /etc/aieyes-dashboard/config.env     # set OFFLINE=1 and the PROXY pairs
sudo systemctl restart aieyes-dashboard
curl -s http://127.0.0.1:3000/healthz        # → ok
```

Then pick one host (or another machine) as the hub: same install, with
`AIEYES_DASHBOARD_HUB=1` and `AIEYES_DASHBOARD_HUB_HOSTS=...` in its config.

Read `docs/airgap-deployment.md` for the full procedure and the checks that
say it works.
