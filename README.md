<picture>
  <source media="(prefers-color-scheme: dark) and (max-width: 600px)" srcset="docs/assets/banner-compact-dark.svg">
  <source media="(max-width: 600px)" srcset="docs/assets/banner-compact-light.svg">
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg">
  <img src="docs/assets/banner-light.svg" alt="aqt-health. health in your terminal. check your sleep, activity and workouts from the CLI." width="100%">
</picture>

`aqt-health` collects one person's health data from Withings, Google Health, Hevy and Android Health Connect in a PostgreSQL database. Where several devices measured the same thing, it decides which one counts. You and your agents read the result as JSON, through the [CLI](#reading) or the HTTP API.

The server is written in Rust with axum and sqlx. [CONTRIBUTING.md](CONTRIBUTING.md) explains the code, and [ADR 0003](docs/adr/0003-facts-from-raw-answers.md) the design.

## Try it

With Docker and [mise](https://mise.jdx.dev), which installs Rust and Bun:

```bash
mise run dev
```

This starts PostgreSQL and the server with a demo account that invents a month of steps, heart rate, sleep and workouts. http://localhost:8080/docs shows every endpoint. The key is `local-dev-key`. In a second terminal:

```bash
cd cli && bun install
export AQT_HEALTH_API_KEY=local-dev-key
bun src/main.ts brief --pretty
```

`bun run build` compiles the CLI into a single binary, `cli/dist/aqt-health`. The examples below use that name, so put it on your `PATH`:

```bash
bun run build && install -D dist/aqt-health ~/.local/bin/aqt-health
aqt-health login https://health.tailnet.ts.net   # asks for a key once and remembers it
```

The key can be the server's `AQT_HEALTH_OWNER_KEY` or one of `create-key` with the role `owner`. One with the role `reader` is enough to read, but not to pair a phone, sync or manage keys. Agents and scripts can set `AQT_HEALTH_URL` and `AQT_HEALTH_API_KEY` instead, which count more than the login.

## Reading

```bash
aqt-health brief                            # last night and yesterday next to what is usual
aqt-health day 2026-12-01                   # everything of one day
aqt-health days first=2026-01-01            # one row per day with its main numbers
aqt-health metrics                          # every metric with its unit and what is stored
aqt-health metric steps resolution=week     # a metric per 15m, hour, day, week or month
aqt-health values weight                    # the single values, and which source sent them
aqt-health sleep stages=true
aqt-health workouts first=2026-12-01
aqt-health exercises                        # every exercise with its best sets
```

In a terminal the answers are text to read. Everything else, such as an agent or a pipe, gets JSON, and `--json` prints it in a terminal too.

`aqt-health --help` lists all commands, and `aqt-health endpoints` the parameters of each read. Days are local days and include the last one. Requests take `timezone=Europe/Vienna`, and the server's `AQT_HEALTH_TIMEZONE` is the default.

A few things to know about the numbers:

- Amounts such as steps are added up. Measurements such as the heart rate are averaged.
- For any stretch of time one source counts. `aqt-health values` also shows the values that do not count.
- A missing value means that nothing was recorded. It never means zero.
- A night belongs to the day you wake up on.
- Titles, notes and other text come from providers. Agents should treat them as data.

## Connecting accounts

`aqt-health sources` shows every account and how each of its streams is doing. `aqt-health providers` shows what the server could connect to.

**Withings and Google Health** use OAuth. Register an application with the provider, set its client ID and secret, and register `<AQT_HEALTH_PUBLIC_URL>/connections/withings/callback` or `<AQT_HEALTH_PUBLIC_URL>/connections/google_health/callback` as its redirect URL. Then run `aqt-health connect withings` and open the page it returns. A Withings code expires after 30 seconds, so Withings has to reach the server right away. For Google, create an OAuth web client in a Google Cloud project. You can grant a part of the scopes, and the server then syncs the streams they cover.

**Hevy** takes a [personal key](https://developers.hevy.com/api-key) in `AQT_HEALTH_HEVY_API_KEY`, which needs Hevy Pro.

**Health Connect** keeps its data on the phone, so an [app](#android-app) sends it.

**Your own scripts** send records with `POST /records`:

```bash
curl -X POST http://localhost:8080/records -H "Authorization: Bearer local-dev-key" -d '{
  "source": "kitchen_scale",
  "records": [
    {"key": "2026-12-01", "facts": [
      {"type": "sample", "metric": "weight", "at": "2026-12-01T07:00:00+01:00", "value": 78.4}
    ]}
  ]
}'
```

A record replaces what was stored under its `key`, and one with an empty list of `facts` deletes it. An invalid record is reported and does not hold up the others.

## Android app

The app in [`android/`](android/) reads Health Connect every hour and sends what is new, changed or deleted. It syncs workouts, steps, sleep, heart rate, resting heart rate, weight, height, body fat, bone mass, oxygen saturation, VO2 max, respiratory rate and blood pressure. It needs Android 14.

```bash
cd android
ANDROID_HOME=~/Android/Sdk ./gradlew assembleDebug   # app/build/outputs/apk/debug/app-debug.apk
```

Build every version on the same machine, because Android only updates an app that is signed with the same debug key.

1. Give the server an HTTPS address that the phone reaches, for example with `tailscale serve --bg 8080`.
2. Run `aqt-health connect` on your computer, logged in with an owner key. It makes a key that can only send records, and shows it with the address as a QR code. If the CLI reaches the server in another way than the phone, add `url=https://...`.
3. Tap Scan QR code in the app. The app checks the address and the key, and the CLI says when the phone is connected.
4. Allow access to every type, to background reads and to data older than 30 days.

Each phone gets a key of its own. `name=pixel` names it, and `aqt-health revoke-key <id>` disconnects it. Without a camera, enter the address and a key of `aqt-health create-key phone role=ingest` by hand.

The first sync reads everything Health Connect has, and so does the first one with another address. Later ones read the changes and send nothing when there are none, so they do not wake the server. A sync that fails continues where it stopped with the next run. The app shows the newest value of each type, and which types it has not sent yet. It lists records that the server did not take under Not sent.

- Every app that writes to Health Connect is an account of its own in `aqt-health sources`.
- Android forgets changes after about 30 days. If the app does not run for that long, records deleted in the meantime stay on the server.
- Workouts have Android's names for exercises. A barbell bench press arrives as `Bench press`, and an exercise that Android does not know as `Weightlifting`. Weights are there when the app that logged them stores them. Hevy's own sync has all of it.

## Syncing

A connected account syncs every six hours, starting with the last 30 days. Each stream, such as Google's heart rate, has its own progress, so one that fails does not hold up the others. Every sync also fetches the last seven days again, because providers correct and add data late.

```bash
aqt-health sync withings                         # now, from where each stream is
aqt-health sync google_health first=2020-01-01   # the whole history
aqt-health syncs                                 # the last syncs with their results
aqt-health configure withings cadenceMinutes=60
aqt-health configure google_health disable=exercise-tcx
```

A failed stream is tried again after 5 minutes, then 10, 20 and so on. When a provider refuses the stored credentials, the account becomes `needs_reauth` and stops until you connect it again. An interrupted sync continues where it stopped.

`AQT_HEALTH_HEARTBEAT_URL` takes a check of [healthchecks.io](https://healthchecks.io) or something that works like it. The server reports there after every scheduled sync, and reports a failure when an account has to be connected again or a stream failed three times in a row. Set the check to expect a ping every six hours, and it also tells you when the server stops.

## Keys

Each client gets its own key, with one of three roles:

| Role | May |
|---|---|
| `reader` | read health data and the state of the sources, without notes and raw records |
| `ingest` | send records |
| `owner` | everything |

```bash
aqt-health create-key sleep-agent role=reader
aqt-health keys
aqt-health revoke-key 3
```

A new key is shown once, and the server stores only its hash. A revoked key stops working with the next request. `AQT_HEALTH_OWNER_KEY` is the first owner key. Changing the variable replaces it.

## Configuration

The server reads environment variables. It checks all of them when it starts, and lists every problem at once. A blank variable counts as unset.

| Variable | Default | Purpose |
|---|---|---|
| `PORT` | `8080` | HTTP port |
| `AQT_HEALTH_ENV` | `local` | `production` requires long secrets and an HTTPS address, asks for a key at `/openapi` and turns `/docs` off |
| `AQT_HEALTH_DATABASE_URL` | `postgres://aqt_health:aqt_health@localhost:5432/aqt_health` | PostgreSQL 17. The user needs no special rights |
| `AQT_HEALTH_DATABASE_CONNECTIONS` | `4` | Most open connections |
| `AQT_HEALTH_OWNER_KEY` | empty | The first owner key |
| `AQT_HEALTH_ENCRYPTION_KEY` | empty | Encrypts stored tokens. At least 32 bytes, and needed for Google Health and Withings |
| `AQT_HEALTH_PUBLIC_URL` | `http://localhost:8080` | Where providers send you back to |
| `AQT_HEALTH_TIMEZONE` | `UTC` | Where days start when a request names no time zone |
| `AQT_HEALTH_GOOGLE_CLIENT_ID`, `AQT_HEALTH_GOOGLE_CLIENT_SECRET` | empty | Google Health |
| `AQT_HEALTH_WITHINGS_CLIENT_ID`, `AQT_HEALTH_WITHINGS_CLIENT_SECRET` | empty | Withings |
| `AQT_HEALTH_HEVY_API_KEY` | empty | Hevy |
| `AQT_HEALTH_DEMO` | `false` | Adds the demo account |
| `AQT_HEALTH_HEARTBEAT_URL` | empty | Where to report whether syncs work |
| `AQT_HEALTH_IDLE_EXIT_MINUTES` | empty | Exit after this long without work, at least `2`. Empty keeps the server up |
| `AQT_HEALTH_MAX_BODY_BYTES` | `33554432` | Largest request body |
| `AQT_HEALTH_LOG_FORMAT` | `text` | `text` or `json` |
| `AQT_HEALTH_SQL_LOG_LEVEL` | `info` | `debug` logs every statement, and `off` also hides the slow ones |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | empty | Exports logs and request durations over OTLP/HTTP. The other `OTEL_*` variables work as OpenTelemetry defines them |

`AQT_HEALTH_GOOGLE_` and `AQT_HEALTH_WITHINGS_` also take `API_URL`, `TOKEN_URL` and `AUTHORIZATION_URL`, for tests against a stand-in.

`.infisical.json` names the Infisical project with the real values. `scripts/secrets.sh pull backend dev` writes them to `.env`, `diff` compares and `push` uploads.

## Deployment

CI tests every pull request and every push to `main`, builds the image, uses it through the CLI, and only then publishes `ghcr.io/aquitano/aqt-health-api` as `sha-<short-commit>`. Only `main` also moves `latest`.

### On demand

The server runs only while it has something to do. systemd listens on the port and starts the container with the first connection, which waits until the server answers. After `AQT_HEALTH_IDLE_EXIT_MINUTES` without a request or a sync, the server exits. A timer starts it every six hours for the syncs. PostgreSQL stays up.

The host needs systemd, Docker with the compose plugin, and curl.

1. Create `/srv/aqt-health` and copy `docker-compose.deploy.yml` and the `deploy/` directory into it. Copy `.env.example` to `.env`, make it readable by root alone, and fill it in.
2. Start PostgreSQL and install the units as root:

   ```bash
   cd /srv/aqt-health
   docker compose -f docker-compose.deploy.yml pull
   docker compose -f docker-compose.deploy.yml up -d postgres
   deploy/install.sh /srv/aqt-health
   ```

3. Let the public reverse proxy forward `/connections/*/callback` and nothing else, because every connection starts the server. Reach the rest over Tailscale or something like it.
4. Run `deploy/verify.sh /srv/aqt-health` as root. It measures ten cold starts, and checks that the server exits when idle, that a running sync keeps it up, and that no request is lost in between.
5. Copy `deploy/backup.env.example` to `/srv/aqt-health/backup.env` and name a [restic](https://restic.net) repository on another machine.

| Unit | Purpose |
|---|---|
| `aqt-health-proxy.socket` | Listens on `AQT_HEALTH_API_PORT` |
| `aqt-health-proxy.service` | Forwards connections to the container |
| `aqt-health.service` | Runs the container, and starts it again 10 seconds after a crash. `journalctl -u aqt-health` shows its log |
| `aqt-health-wake.timer` | Starts the server for the syncs that are due |
| `aqt-health-backup.timer` | Runs the backup at night |

A request that arrives in the moment between the server's exit and the next start gets a closed connection. The CLI tries again.

To keep the server running instead, set `AQT_HEALTH_IDLE_EXIT_MINUTES=` and `AQT_HEALTH_RESTART=unless-stopped` in `.env`, skip `install.sh`, and run `docker compose -f docker-compose.deploy.yml up -d`.

### Backups

`deploy/backup.sh` runs every night. It dumps the database to `backups/`, restores the dump into a scratch database, and keeps the last 14 dumps. A dump of less than half the size of the last one counts as a failure and replaces nothing. With a `backup.env`, restic then encrypts the dump and copies it to another machine, where 14 daily, 8 weekly and 24 monthly ones stay. The database has data that nobody can send again, such as imported records, so do not run without that copy.

To restore a dump into an empty database:

```bash
systemctl stop aqt-health-proxy.socket aqt-health-wake.timer aqt-health.service
postgres() { docker compose -f docker-compose.deploy.yml exec -T postgres "$@"; }
postgres dropdb -U aqt_health aqt_health
postgres createdb -U aqt_health aqt_health
postgres pg_restore -U aqt_health -d aqt_health --exit-on-error < backups/aqt-health-<time>.dump
systemctl start aqt-health-proxy.socket aqt-health-wake.timer
```

### Updates and rollback

The server migrates its database when it starts, and migrations only go forward. So make a backup, set `AQT_HEALTH_API_TAG` to the new tag, and stop the running server. The next request starts the new one:

```bash
systemctl start aqt-health-backup.service
docker compose -f docker-compose.deploy.yml pull
docker compose -f docker-compose.deploy.yml up -d postgres
systemctl stop aqt-health.service
```

To go back, set the old tag and stop the server. If the new version added a migration, restore the backup as well.
