# Moving from the Kotlin server

The new server starts with an empty database next to the old one and fills it itself: it fetches the history from the providers again, and the phone sends everything Health Connect has. The old server and its database stay as they are, so going back means using the old address again. Delete this directory after the move.

`/srv/aqt-health` stands for the directory of the Kotlin server.

## 1. Start both side by side

```bash
git clone --branch refactor/rust-backend https://github.com/Aquitano/aqt-health /srv/aqt-health-next
cd /srv/aqt-health-next
deploy/kotlin/env.sh /srv/aqt-health        # writes .env, and prints two addresses to register
docker compose -f docker-compose.deploy.yml up --detach --wait
curl -fsS http://127.0.0.1:8090/health
```

The script takes the time zone as Europe/Vienna and the image of the checked out commit. CI publishes that image.

## 2. Make it reachable

- Add the two printed addresses at Google and Withings. Keep the old ones.
- Let the public reverse proxy forward `/connections/*/callback` to `127.0.0.1:8090`. The callbacks of the old server have other paths and stay.
- Give the phone and the CLI an address: `tailscale serve --bg --https=8443 8090`.

## 3. Connect the accounts

On your computer, with the CLI from this branch (`cd cli && bun install && bun run build`):

```bash
export AQT_HEALTH_URL=https://<machine>.<tailnet>.ts.net:8443
export AQT_HEALTH_API_KEY=...               # AQT_HEALTH_OWNER_KEY in /srv/aqt-health-next/.env
aqt-health sources                          # Hevy is there already, if it has a key
aqt-health connect google_health            # open the page it returns
aqt-health syncs                            # how the first 30 days are going
```

Connect Withings last. Its documentation does not say whether a second connection ends the first, so the old server may have to be connected again if you return to it.

## 4. Compare

```bash
deploy/kotlin/compare.sh /srv/aqt-health    # the last 14 days, or name the first and last day
```

Small differences in steps and heart rate are expected, because overlapping sources are resolved by other rules. A missing night or a day with half of its steps is not. `aqt-health values steps first=... last=...` shows what each source sent.

## 5. Fill it up

```bash
aqt-health sync google_health first=2020-01-01
aqt-health sync withings first=2020-01-01
aqt-health create-key phone role=ingest
```

Install version 0.3.0 of the app over the old one and enter the new address and key. From then on the phone sends only to the new server. Compare again with older days.

Records that your own scripts pushed to the old server do not come along. `POST /records` takes them.

## 6. Switch

Stop the old units and server first, because the new ones have the same names:

```bash
systemctl disable --now aqt-health-proxy.socket aqt-health-wake.timer
systemctl stop aqt-health.service
docker compose -f /srv/aqt-health/docker-compose.deploy.yml stop
```

To run only on demand, remove `AQT_HEALTH_RESTART` from `/srv/aqt-health-next/.env`, set `AQT_HEALTH_IDLE_EXIT_MINUTES=10`, and then:

```bash
cd /srv/aqt-health-next
docker compose -f docker-compose.deploy.yml rm --stop --force app
deploy/install.sh /srv/aqt-health-next
```

The server keeps its port 8090, so the phone, the CLI and the proxy stay as they are. Set up the [backup](../../README.md#backups) to another machine now, and keep the old volume `aqt-health-deploy_aqt_health_pgdata` until you trust the new server.

To go back before that, run `deploy/install.sh /srv/aqt-health` from the old directory.
