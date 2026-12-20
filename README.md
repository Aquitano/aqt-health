<picture>
  <source media="(prefers-color-scheme: dark) and (max-width: 600px)" srcset="docs/assets/banner-compact-dark.svg">
  <source media="(max-width: 600px)" srcset="docs/assets/banner-compact-light.svg">
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg">
  <img src="docs/assets/banner-light.svg" alt="aqt-health. health in your terminal. check your sleep, activity and workouts from the CLI." width="100%">
</picture>

`aqt-health` syncs Withings, Google Health and Hevy into one personal PostgreSQL database. The [CLI](#reading-data) lets you and your agents check connections, start syncs, import Android Health Connect backups and query the results as JSON.

The single-user API runs on Kotlin and Ktor. It uses Exposed for database access and Flyway for migrations.

## Run locally

You need JDK 25 (`mise.toml` pins Temurin 25) and Docker.

The compose file does not publish PostgreSQL to the host. Copy the override that does, then start the database:

```bash
cp docker-compose.override.example.yml docker-compose.override.yml
docker compose up -d postgres
```

Then run the app against it:

```bash
export AQT_HEALTH_BOOTSTRAP_API_KEY="local-dev-key"
./gradlew run
```

In PowerShell, set `$env:AQT_HEALTH_BOOTSTRAP_API_KEY = "local-dev-key"` and run `.\gradlew.bat run`. The database defaults match the compose file, and Flyway migrates the schema at startup.

`curl http://localhost:8080/api/v2/admin/health` needs no key. The other endpoints, apart from the OAuth callbacks, take `Authorization: Bearer <api-key>`. Outside production, `/openapi` serves the spec and `/swagger` serves Swagger UI.

## Configuration

`src/main/resources/application.yaml` maps environment variables to config, and `AppConfig.kt` validates them at startup.

| Variable | Default | Purpose |
|---|---|---|
| `PORT` | `8080` | HTTP port |
| `AQT_HEALTH_ENV` | `local` | `local` or `production`; see [production validation](#production-validation) |
| `AQT_HEALTH_JDBC_URL` | `jdbc:postgresql://localhost:5432/aqt_health` | Database URL |
| `AQT_HEALTH_DB_USER`, `AQT_HEALTH_DB_PASSWORD` | `aqt_health` | Database credentials |
| `AQT_HEALTH_DB_MAX_POOL_SIZE` | `10` | Hikari pool size |
| `AQT_HEALTH_DB_IDLE_IN_TRANSACTION_TIMEOUT` | `1m` | PostgreSQL ends an app session left idle inside a transaction after this long |
| `AQT_HEALTH_INGESTION_MAX_BODY_BYTES` | `33554432` | Largest ingestion request body; larger ones get `413` |
| `AQT_HEALTH_BOOTSTRAP_CLIENT_NAME` | `local-admin` | Name of the API client created from the bootstrap key |
| `AQT_HEALTH_BOOTSTRAP_API_KEY` | empty | API key to create or rotate at startup |
| `AQT_HEALTH_HEVY_API_KEY` | empty | Optional [personal Hevy key](https://developers.hevy.com/api-key) for the server |
| `AQT_HEALTH_LOG_FORMAT` | `text` | `text` or `json` log lines on stdout |
| `AQT_HEALTH_IDLE_EXIT_AFTER` | empty | Exit with code 0 once nothing has run for this long, such as `10m`, and at least `2m`; empty keeps the app up. See [deployment](#deployment) |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | empty | Turns on OTLP export; see [telemetry](#telemetry) |

Google Health and Withings each take seven variables with the prefix `AQT_HEALTH_GOOGLE_` or `AQT_HEALTH_WITHINGS_`.

- `CLIENT_ID`, `CLIENT_SECRET` and `REDIRECT_URI` come from the provider's OAuth app registration.
- `TOKEN_ENCRYPTION_KEY` encrypts the stored OAuth tokens and must be at least 32 bytes. Startup fails without it once the provider's client ID or secret is set.
- `API_BASE_URL`, `OAUTH_TOKEN_URL` and `OAUTH_AUTH_URL` default to the provider's public endpoints and only change for testing.

The app stores the bootstrap key only as a SHA-256 hash in `api_clients`. With no bootstrap key, the app still starts, but only clients already in the table can call it.

Migrations run `CREATE EXTENSION IF NOT EXISTS btree_gist`. On a managed database where the app user cannot create extensions, enable `btree_gist` before the first start.

### Production validation

With `AQT_HEALTH_ENV=production`, the app refuses to start, before it connects to the database, unless:

- the bootstrap API key is set, at least 32 bytes and not a placeholder, and the client name is set and not `local-admin`;
- the JDBC URL does not point at localhost and the database credentials are not the compose default `aqt_health`;
- both OAuth providers have a client ID, client secret and a token encryption key of at least 32 bytes;
- both redirect URIs are public HTTPS URLs, and the provider API, token and authorization URLs are HTTPS.

The check rejects values that contain placeholder markers such as `replace-with`, `changeme`, `example.` or `local-dev`. In production `/openapi` requires an API key and Swagger UI is off.

### Secrets

Copy `.env.example` to `.env` for real values; git ignores `.env`. The example's top block is a production template, and the commented block at the end holds local values.

Docker Compose reads `.env` on its own, but `./gradlew run` does not. Load it into the shell first:

```bash
set -a; . ./.env; set +a
```

```powershell
Get-Content .env | Where-Object { $_ -and $_ -notmatch '^\s*#' } | ForEach-Object {
  $name, $value = $_ -split '=', 2
  [Environment]::SetEnvironmentVariable($name.Trim(), $value.Trim(), 'Process')
}
```

`.infisical.json` points at the Infisical project that holds the backend variables. After logging in with the Infisical CLI, run from a POSIX shell such as Git Bash:

```sh
sh scripts/secrets.sh pull backend dev
sh scripts/secrets.sh diff backend dev
sh scripts/secrets.sh push backend dev
```

`pull` replaces `.env` and refuses an empty export. `push` asks for confirmation. `diff` prints secret values, so keep its output out of shared logs.

## Read-only keys for agents

One installation holds one person's data. Give each agent its own read-only key. A key can read health summaries, individual measurements, workouts, source status and sync history for every connected device. It cannot change data, start OAuth, run syncs, manage keys or inspect raw ingestion and data point payloads. Workout and exercise notes and provider-specific workout details are omitted on agent reads. Titles and source identifiers remain visible.

Run these commands in a private terminal with the CLI configured with the owner's `AQT_HEALTH_API_KEY`.

```bash
aqt-health agent-key create sleep
aqt-health agent-key list
```

The create command returns `id`, `name` and `apiKey`. Store the returned `apiKey` in the agent's secret store as `AQT_HEALTH_API_KEY`. The server stores only its hash. The list command returns IDs, names and creation times. To revoke key 42, run `aqt-health agent-key revoke 42` as the owner. Revocation applies on the next request. To rotate a key without downtime, create one with a new name, switch the agent to it, then revoke the old ID.

The owner API accepts `POST /api/v2/admin/agent-keys` with `{"name":"sleep"}`, `GET /api/v2/admin/agent-keys` and `DELETE /api/v2/admin/agent-keys/{id}`. An agent receives HTTP 403 with `owner_key_required` for restricted operations. A revoked key receives HTTP 401.

## Telemetry

Logs always go to stdout. Setting `OTEL_EXPORTER_OTLP_ENDPOINT` also exports HTTP server metrics and every log event over OTLP/HTTP. The OpenTelemetry SDK reads the standard `OTEL_*` variables. The app only sets the defaults for the service name (`aqt-health`), the protocol (`http/protobuf`) and traces (off). For OpenObserve:

```sh
OTEL_EXPORTER_OTLP_ENDPOINT=https://openobserve.example.com/api/<organization>
OTEL_EXPORTER_OTLP_HEADERS=Authorization=Basic%20<base64 user:password>
OTEL_RESOURCE_ATTRIBUTES=deployment.environment.name=production
```

The SDK URL-decodes header values, so write a `+` in the base64 credential as `%2B`.

## Deployment

When a push to `main` changes the backend, CI publishes `ghcr.io/aquitano/aqt-health-api` with the tags `latest` and `sha-<short-commit>`. The package is public, so the server needs no registry login.

On the server, put `docker-compose.deploy.yml` and a filled-in `.env` in a directory outside any checkout. The deploy file runs in production mode, logs JSON and passes the `OTEL_*` variables through. It refuses to start without `AQT_HEALTH_DB_PASSWORD` or without `AQT_HEALTH_API_TAG`, which names a `sha-<short-commit>` tag. `POSTGRES_DB` names the database for both containers. The compose project defaults to `aqt-health-deploy`, so the data lives in the `aqt-health-deploy_aqt_health_pgdata` volume whatever the directory is called. Setting `COMPOSE_PROJECT_NAME` or passing `-p` overrides that.

### On demand

The app runs only while it syncs or answers a request. systemd listens on `127.0.0.1:8080` and starts the app container on the first connection. That connection waits in the kernel backlog while the app starts, so it is never refused. With the image's AOT cache, a cold read through the socket took a median of 3.2 seconds on a busy 8-core machine. Once nothing has run for `AQT_HEALTH_IDLE_EXIT_AFTER` (`10m` in the deploy file), the app exits with code 0 and systemd waits for the next connection. PostgreSQL stays up with 32 MB of shared buffers and room for 20 connections, and the app's pool takes 4 of them.

The host needs systemd, Docker with the compose plugin, and curl. The units use curl to wait for the app to answer and to wake it on a timer.

As root, run the installer from a copy of this repo's `deploy/` directory and pass it the deploy directory:

```bash
deploy/install.sh /srv/aqt-health
```

The script fills in the deploy directory and ports, then enables the socket and the wake timer. `AQT_HEALTH_API_PORT` (default `8080`) is the port clients call, and the socket listens on it. The always-on deploy publishes the API on the same port. `AQT_HEALTH_APP_PORT` (default `8081`) is the loopback port the app container publishes behind the socket. Both come from the environment or the deploy directory's `.env`, and the script refuses two equal ports. After changing a port, run the script again. It stops the app and restarts the socket on the new port. The units in `deploy/systemd`:

- `aqt-health-proxy.socket` listens on `127.0.0.1:8080`.
- `aqt-health-proxy.service` forwards the socket to the app with `systemd-socket-proxyd`. It stops when the app stops, and the socket then waits for the next connection.
- `aqt-health.service` runs the app with `docker compose run` on `127.0.0.1:8081` and counts as started once `GET /api/v2/admin/health` answers. Once the app has answered, a crash restarts it 10 seconds later. A crash before it answers, such as a bad `.env` value or a failing migration, retries only after the 300-second start timeout. The app service has `restart: "no"`, so systemd is the only thing that restarts it. The app logs to the journal, so read them with `journalctl -u aqt-health`.
- `aqt-health-wake.timer` starts the app at 05:00 and 17:00. The scheduler's first pass at startup runs the scheduled syncs that are due, and the app exits again once they finish.

A request, a sync job, a replay and a running scheduler or derived-rebuild pass each keep the app up while they run. Only a request answered with a status below 400 restarts the idle window, so a 401 or a 404 does not. `GET /api/v2/admin/health` does neither, so the readiness check and the Docker healthcheck cannot keep the app up.

Every connection to the socket starts the app, so keep the API off the public internet. The OAuth callbacks need a public HTTPS URL, so have the public reverse proxy forward only `/api/v2/providers/*/oauth/callback`, and reach everything else over Tailscale.

A scheduled sync sets its next run to the time it ran plus `cadenceMinutes`. The app stays up for the idle window after a wake and checks for due syncs every minute, so with the default 1440 a sync that comes due a few seconds after the wake still runs, about a minute later each day. Once that drift passes the idle window, the sync waits for the next wake. Set `cadenceMinutes` to 660 on each account's scheduled sync, so each run comes due before the next wake and syncs run at every wake. List a provider's accounts, then update each one:

```bash
key=$(sed -n 's/^AQT_HEALTH_BOOTSTRAP_API_KEY=//p' .env)
curl -H "Authorization: Bearer $key" http://127.0.0.1:8080/api/v2/providers/withings/accounts
curl -X PUT -H "Authorization: Bearer $key" -H 'Content-Type: application/json' \
  -d '{"cadenceMinutes":660}' \
  http://127.0.0.1:8080/api/v2/providers/withings/accounts/<providerInstanceId>/scheduled-sync
```

Do the same for `google-health`. The update keeps the sync's other settings and its next run.

A request that lands between the app's exit and the proxy stopping, a gap of 0.2 to 1.5 seconds on a busy 8-core machine, gets a closed connection. The `aqt-health` CLI retries a read up to twice, two seconds apart.

Run `deploy/verify.sh /srv/aqt-health` as root to check the setup end to end: cold reads through the socket, a replay that outlives its client, the exit afterwards, and probes across an exit. It takes about three idle windows plus ten cold starts. Its replay check locks `ingestion_records` for one idle window plus 30 seconds, so ingestion requests wait that long.

#### First install

1. Merge to `main` and wait for the "Build API image" workflow. Take the `sha-<short-commit>` tag of the merge commit and check that it exists with `docker manifest inspect ghcr.io/aquitano/aqt-health-api:sha-<short-commit>`.
2. On the server, check for Docker with the compose plugin, curl and `/usr/lib/systemd/systemd-socket-proxyd`.
3. Create `/srv/aqt-health`, copy `docker-compose.deploy.yml` into it, and copy `.env.example` to `.env`. Fill in every value of the top block and set `AQT_HEALTH_API_TAG`. `openssl rand -base64 48` makes a key long enough for the API key and both token encryption keys. PostgreSQL reads `POSTGRES_DB`, `AQT_HEALTH_DB_USER` and `AQT_HEALTH_DB_PASSWORD` only when it creates the volume, so changing them later breaks the login.
4. Pull the images and start PostgreSQL:

   ```bash
   cd /srv/aqt-health
   docker compose -f docker-compose.deploy.yml pull
   docker compose -f docker-compose.deploy.yml up -d postgres
   ```

5. Copy this repo's `deploy/` folder to the server and run `deploy/install.sh /srv/aqt-health` as root.
6. Read through the socket. The first cold start runs every migration on the empty database, which takes a few seconds:

   ```bash
   key=$(sed -n 's/^AQT_HEALTH_BOOTSTRAP_API_KEY=//p' .env)
   curl -H "Authorization: Bearer $key" http://127.0.0.1:8080/api/v2/providers
   ```

7. Run `deploy/verify.sh /srv/aqt-health` as root while the database is still empty, so its replay check locks nothing that matters. Later runs take `--skip-replay`.
8. Point the public reverse proxy at the two OAuth callbacks only, register those URLs with Google and Withings, and connect each account as described under [Providers](#providers).
9. Set `cadenceMinutes` to 660 on each scheduled sync, as above.

#### Updates and rollback

Migrations run on every start and only go forward. Back up the database before each update:

```bash
docker compose -f docker-compose.deploy.yml exec -T postgres sh -c 'pg_dump -U "$POSTGRES_USER" -Fc "$POSTGRES_DB"' > aqt-health-$(date +%F).dump
```

Then set `AQT_HEALTH_API_TAG` to the new tag, pull the app image and stop the running app. The next request or wake starts the new image, and it migrates the database before it answers:

```bash
docker compose -f docker-compose.deploy.yml pull app
systemctl stop aqt-health.service
```

A start that does not answer within 300 seconds fails, and a migration that rewrites a large table can take that long. For such a release, run the new image once by hand. Stop the socket and the wake timer first, so no request or wake starts a second app that waits on the migration. The app migrates, then exits after the idle window:

```bash
systemctl stop aqt-health-proxy.socket aqt-health-wake.timer aqt-health.service
docker compose -f docker-compose.deploy.yml run --rm -e AQT_HEALTH_IDLE_EXIT_AFTER=2m app
systemctl start aqt-health-proxy.socket aqt-health-wake.timer
```

To roll back a release that added no migration, set the old tag again and stop the app. If it added one, the old code was not written for the new schema, so also replace the database with the backup before the old tag starts. Stop the socket and the timer here too, since an app that starts during the restore holds connections that make `dropdb` fail:

```bash
systemctl stop aqt-health-proxy.socket aqt-health-wake.timer aqt-health.service
docker compose -f docker-compose.deploy.yml exec -T postgres sh -c 'dropdb -U "$POSTGRES_USER" "$POSTGRES_DB" && createdb -U "$POSTGRES_USER" "$POSTGRES_DB" && pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB"' < aqt-health-<date>.dump
systemctl start aqt-health-proxy.socket aqt-health-wake.timer
```

### Always on

To keep the app running instead, first turn off the on-demand units if you installed them. Stopping `aqt-health.service` also stops the proxy, which still holds the port while the app runs:

```bash
systemctl disable --now aqt-health-proxy.socket aqt-health-wake.timer
systemctl stop aqt-health.service
```

Then set `AQT_HEALTH_IDLE_EXIT_AFTER=` (empty) in `.env`, leave `AQT_HEALTH_APP_PORT` out of it, and run:

```bash
docker compose -f docker-compose.deploy.yml up -d
```

The API then listens on `127.0.0.1:8080`, or on `AQT_HEALTH_API_PORT`, so put a reverse proxy or Tailscale in front. The app service has `restart: "no"`, so on this path Docker neither restarts a crashed app nor starts it after a reboot. Change it to `restart: unless-stopped` if you run the app this way.

`docker-compose.yml` builds the image from source instead. Its app service also defaults to production mode, so it needs a production `.env` as well.

## Storage model

The ingestion log (`ingestion_batches` and `ingestion_records`) is the source of truth. Provider syncs and the ingestion endpoint append to it, and its rows are never deleted. The metric data is a projection of the log: the per-provider metric tables, the canonical tables that pick one source where providers overlap, and the daily step buckets. `POST /api/v2/admin/replay` rebuilds projections from the log. [ADR 0001](docs/adr/0001-single-user-event-log-with-projections.md) records this design and the single-user constraint.

Reads return the canonical result. Where providers overlap, the better-ranked one wins, and the ranking is per metric in `MetricCatalogBootstrap`. A `provider` filter narrows the canonical result, so `provider=withings` returns the rows Withings won, not everything Withings recorded.

## Ingesting data

`POST /api/v2/ingestion/batches` takes a batch of normalized records from a trusted script:

```bash
curl -X POST http://localhost:8080/api/v2/ingestion/batches \
  -H "Authorization: Bearer local-dev-key" \
  -H "Content-Type: application/json" \
  -d '{
    "provider": "health_connect",
    "providerInstanceId": "pixel-8-health-connect",
    "batchExternalId": "export-2026-04-19",
    "ingestedAt": "2026-04-19T10:00:00Z",
    "sourcePayload": {"exportId": "export-2026-04-19"},
    "records": [
      {"type": "scalar", "providerRecordId": "hr-1", "measuredAt": "2026-04-19T08:30:00Z", "metricType": "heart_rate", "value": 62}
    ]
  }'
```

Resending a `batchExternalId` for the same provider account returns the stored batch. A new batch can correct a previous record by reusing its `providerRecordId`. The spec lists the record types and their fields.

### Android Health Connect backups

The [Health Connect API](https://developer.android.com/health-and-fitness/health-connect/read-data) reads a store on the phone. Google Health can return third-party records that reached Google. To include records that stayed on the phone, [export a Health Connect backup](https://support.google.com/android/answer/15323271?hl=en) and run the CLI on the ZIP or the extracted `health_connect_export.db`.

```bash
aqt-health import-health-connect "Health Connect.zip"
aqt-health import-health-connect "Health Connect.zip" --apply
aqt-health data-points
aqt-health data-points nutrition provider=health-connect
```

The first command previews counts locally without an API key. Use a trusted backup. If the uncompressed database exceeds 2 GiB, pass the extracted `.db` file directly. The CLI removes its temporary database when the import ends.

`--apply` sends the health records to `AQT_HEALTH_URL`, including notes, location tracks and any sensitive categories in the export. The server keeps an append-only ingestion log. The CLI ignores app icons and access logs.

The importer reads timestamped record tables with UUIDs. It keeps Android's original units and nested samples, sleep stages, exercise segments and laps. Each writing app gets its own source when the export identifies it. Exercises appear in `workouts`. Other records are available through `data-points`. Supported readings also populate steps, sleep, heart rate, blood pressure and body metrics. For example, weight in grams becomes kilograms in `metrics/weight`.

Run the command again for each new backup. Repeating an unchanged batch is safe. A later backup can correct a record with the same UUID, including restoring a previous value. A step count of zero clears the earlier interval. A missing row leaves it in place. Android can change this backup format between releases.

### Android sync app

The app in [`android/`](android/) reads Health Connect on the phone every hour and sends new and changed records to `POST /api/v2/ingestion/batches`. It syncs workouts, steps, sleep, heart rate, resting heart rate, weight, height, body fat, bone mass, oxygen saturation, VO2 max, respiratory rate and blood pressure. It needs Android 14 or later.

```bash
cd android
ANDROID_HOME=~/Android/Sdk ./gradlew testDebugUnitTest assembleDebug
```

Install `android/app/build/outputs/apk/debug/app-debug.apk` on the phone. Updates must be built with the same debug key, so build every release on the same machine. Open the app, enter the server URL and the owner's API key, and tap Save. Read-only agent keys cannot upload. The URL must use HTTPS, even inside the tailnet, because off the tailnet a Tailscale name or address can resolve or route to another network. On the server, `tailscale serve --bg 8080`, for example, serves the API over HTTPS at its `.ts.net` name. Then tap Grant Health Connect access and allow every type, background reads and data older than 30 days.

The first sync reads every stored record of each allowed type. Later syncs ask Health Connect for changes since the last one, and a run without changes sends no request, so it does not wake an on-demand server. Each type moves its position forward only after the server stores the batch. An interrupted run repeats records instead of losing them, and the server skips records it already has. Without the tailnet, the run fails and the next hourly run tries again. A record the server cannot store, such as a step interval that ends when it starts, is left out and listed in the app under Not sent. A new server URL, or granting access to data older than 30 days later on, starts a new full read.

The app writes the same provider accounts and record IDs as the backup importer, so a backup import does not count a record twice. A backup has no set weight, though, so importing one after the app has synced replaces the weights the app sent for those workouts. The app reads older records itself, so stop importing backups once it runs.

Deleting a record on the phone deletes it on the server, along with the metric derived from it. Health Connect reports only the ID of a deleted record, so the app sends the deletion to every app account that wrote that type. A server from before deletions covered every type refuses them, and that type waits until the server is updated. If the app does not run for about 30 days, Health Connect drops its change history and the app reads everything again. Records deleted during that gap stay on the server.

Exercise segments carry Android's segment type, not the exercise name from Hevy. A barbell bench press arrives as `Bench press`, and an exercise Android has no type for arrives as `Weightlifting`. Set weight, set index and effort reach the server only when the writing app stores them and the phone supports them. The app shows whether the phone can store set weight and how many sets of the latest Hevy workout had reps and weight.

## Providers

Run `aqt-health status` for connection states and the data types each account can read. `aqt-health sync <provider>` starts a background job and returns its ID. Check `aqt-health sync-job <provider> <id>` until `terminal` is true. Omit the ID for the latest job. A finished job can have errors, so check `status`, `errorCount` and `errorMessage`.

Schedules start disabled. `aqt-health schedule <provider>` reads the settings and per-type checkpoints. Pass `enabled=true` to enable syncs or `enabled=false` to pause them. The default cadence is 24 hours with a seven-day overlap. A schedule needs a running server or the [on-demand wake timer](#on-demand). When several accounts are connected, pass `providerInstanceId=...` from the status response.

Withings and Google Health use OAuth. Disconnecting clears the local tokens. Revoke access separately at the provider. When a refresh token stops working, the account moves to `needs_reauth` and syncs skip it until it reconnects.

## Hevy provider

Set `AQT_HEALTH_HEVY_API_KEY` in the server's environment and restart the server. [Hevy requires Pro for personal keys](https://developers.hevy.com/). Keep the key on the server. Agents use their usual aqt-health API key.

```bash
aqt-health status hevy
aqt-health schedule hevy enabled=true cadenceMinutes=60
aqt-health schedule hevy
aqt-health lifts "bench press"
aqt-health workouts exercise="bench press" latest=true
```

The first scheduled run reads the full Hevy workout event history. Later runs use the last checkpoint and overlap to pick up edits and deletions. After removing the key, you can still inspect an existing schedule and disable it with `aqt-health schedule hevy enabled=false`.

For a one-off full refresh, run `aqt-health sync hevy`. With a date range, the server selects the latest change per workout within that range. It includes `from` and excludes `to`. Backfills preserve newer edits and deletions already synced. The `workouts` command filters by workout start time. All requests to Hevy are reads.

Workouts include ordered exercises and sets, template and superset IDs, notes, routine references, set types, weights in kg, reps, RPE, duration, distance and custom metrics when logged. `volumeKg` sums weight times reps, including warmups, where both are present. Negative assistance weights count toward sets and reps only. To keep volume totals finite, the server rejects set weights outside ±1,000,000 kg.

Each source reports its own sessions. The same workout can appear in both Hevy and a phone backup. Use `workouts provider=hevy` or `lifts provider=hevy` to count just the Hevy sessions.

## Exercise progress

```bash
aqt-health progress "bench press"
aqt-health progress exerciseTemplateId=79D0BB3A provider=hevy limit=6
```

`GET /api/v2/workouts/progress` looks at the latest 12 matching workouts by default. Use `limit` from 1 to 50. A name matches part of the exercise title. Use the template ID from `lifts` to follow one variant through a rename. The API accepts the same date and source filters as `workouts/exercises`. Each source has its own history. The CLI includes source names.

Each history lists sessions newest first. Only the matching exercises appear. `workingVolumeKg` sums weight times reps when every working set has both measurements. Warmups and assisted sets with negative weights are separate. A missing measurement leaves volume unknown. Notes and workout details stay out of this response.

Between consecutive sessions, `repDelta` compares the most reps at the same weight. `weightDeltaKg` compares the heaviest weight at the same reps. Both use the same set type and RPE. Two sets with no RPE can match with `effortRecorded=false`. A pair with no comparable sets has an empty `changes` list. Use `hasMoreWorkouts` to tell when the selected range contains older sessions.

## Google Health provider

The server requests [all available sources](https://developers.google.com/health/filters) and keeps the response pages in the ingestion log. It uses Google's generated v4 client for reconciled measurements and daily roll-ups. It also reads list-only records, account data and [v4beta data types](https://developers.google.com/health/data-types) over HTTP.

Google Cloud setup:

1. Create or choose a Google Cloud project and configure its OAuth consent screen.
2. Create an OAuth web client.
3. Add the redirect URI, `http://localhost:8080/api/v2/providers/google-health/oauth/callback` locally or the public HTTPS URL in production.
4. Put the client ID, client secret, redirect URI and a token encryption key in `.env`.

The server requests the following [read scopes](https://developers.google.com/health/scopes). Reconnect an existing account to grant new permissions. You can grant a subset.

- `https://www.googleapis.com/auth/googlehealth.activity_and_fitness.readonly`
- `https://www.googleapis.com/auth/googlehealth.health_metrics_and_measurements.readonly`
- `https://www.googleapis.com/auth/googlehealth.sleep.readonly`
- `https://www.googleapis.com/auth/googlehealth.nutrition.readonly`
- `https://www.googleapis.com/auth/googlehealth.ecg.readonly`
- `https://www.googleapis.com/auth/googlehealth.irn.readonly`
- `https://www.googleapis.com/auth/googlehealth.mindfulness.readonly`
- `https://www.googleapis.com/auth/googlehealth.location.readonly`
- `https://www.googleapis.com/auth/googlehealth.profile.readonly`
- `https://www.googleapis.com/auth/googlehealth.settings.readonly`

Run `aqt-health connect google-health` and open the returned `authorizationUrl`. Google redirects to the callback, which stores encrypted tokens. Check `accounts[].availableDataTypes` in `aqt-health status google-health`. The full list is available through `aqt-health get providers/google-health`. Existing schedules that selected all previous defaults gain the new types. Custom subsets stay unchanged.

Start a sync with:

```bash
curl -X POST http://localhost:8080/api/v2/providers/google-health/sync-jobs \
  -H "Authorization: Bearer local-dev-key" \
  -H "Content-Type: application/json" \
  -d '{"from": "2026-04-01T00:00:00Z", "to": "2026-04-20T00:00:00Z"}'
```

By default the job reads the past seven days for all granted types. Most types use one-day UTC windows. Manual jobs reuse completed measurement windows. Scheduled runs refresh them. Account snapshots always refresh. Use `aqt-health sync google-health dataTypes=exercise,weight` for a smaller job. For a backfill, pass both `from` and `to` as UTC timestamps, up to 1,095 days per job.

For workouts, GPS tracks, meals and hydration, a backfill includes entries that start at or after `from` and before `to` in UTC. This includes entries whose local date falls on the previous or next day. When Google supplies a workout edit time, the server uses it to keep a late response from moving the workout or its track back to an earlier date.

If an unnamed measurement has an invalid value, the server waits for a complete set of unnamed readings of that type at that timestamp. Other timestamps and readings with Google IDs still sync. Even if a scheduled run found the invalid value, retrying the same backfill fetches that type and UTC day from Google again.

- `exercise` adds workouts with Google's session metrics, splits and events. With location and fitness access, `exercise-tcx` stores [GPS tracks](https://developers.google.com/health/data-types/workouts) separately under the same provider record ID.
- `activity` combines daily distance, calories, active minutes, elevation and heart rate. Google takes priority over Withings for a whole activity summary. Overnight daily metrics carry the date of the morning the night ended.
- `metrics` includes height, glucose, temperature, oxygen saturation and VO2 max. `data-points` exposes detailed records such as active and basal energy, meals, hydration, ECGs, mobility samples, notifications and mindfulness sessions. A data type can have permission and still have no records.
- `profile`, `settings`, `paired-devices` and `irn-profile` return the latest account snapshot. Its timestamp is when the server observed it, even for a historical sync.

Poll `GET /api/v2/providers/google-health/sync-jobs/{jobId}` for progress. The job keeps running if the client disconnects.

After a restart, the app reruns unfinished jobs from the start, which is safe because ingestion skips records it already has. `restartCount` on the job counts these reruns. A job is rerun at most three times, and the next restart marks it failed.

Ingestion skips overlapping Google Health step intervals from the same account as duplicates. Steps stored by versions that read with `list` stay inflated where devices overlapped. Raw rows are never deleted, so only a backfill into a fresh database repairs them.

## Withings provider

Withings developer setup:

1. Create or choose a Withings developer application.
2. Add the callback URL, `http://localhost:8080/api/v2/providers/withings/oauth/callback` locally or the public HTTPS URL in production.
3. Put the client ID, client secret, redirect URI and a token encryption key in `.env`.

The app requests the scopes `user.info`, `user.metrics` and `user.activity`.

Connecting and syncing work as for Google Health, under `/api/v2/providers/withings/`. A Withings authorization code expires after 30 seconds, so the callback must reach the app right away.

The raw Withings responses stay in the ingestion log in full. Metrics without a table yet, such as SpO2, temperature or vascular age, exist only there until a projection reads them.

## Counting workouts across devices

Use `aqt-health day 2026-04-19 modules=workouts timezone=Europe/Berlin` for one day's sessions. `workoutSummary.recordCount` counts the original records and `workoutCount` counts the sessions after matching copies. The day follows the local start time.

The day view combines workouts from different accounts when their start and end times match exactly, the duration is positive and the activity and titles agree or give no conflicting detail. It compares logged sets by exercise. It compares phone segment names only with other segment names, since a phone may label a whole lifting session as weightlifting. The server matches biking, running, walking, strength training and weightlifting across [Health Connect](https://developer.android.com/reference/android/health/connect/datatypes/ExerciseSessionType) and [Google Health](https://developers.google.com/health/reference/rest/v4/users.dataTypes.dataPoints). It prefers a record with weighted sets, then logged reps, then other logged sets ahead of phone segments. With sources enabled, `alsoRecordedBy` lists the other accounts. Filtering by provider happens before matching.

Different times, conflicting details or multiple records from one account keep the sessions separate. Overlapping sessions carry `possibleDuplicate`. Check them before using the count. The summary omits duration if there are no records or any unresolved overlaps. `aqt-health workouts` still returns every original.

## Reading data

The server's OpenAPI document is the endpoint reference. The CLI lists it:

```bash
cd cli
bun install
export AQT_HEALTH_URL=http://localhost:8080
export AQT_HEALTH_API_KEY=local-dev-key

bun src/main.ts endpoints                          # every read endpoint
bun src/main.ts endpoints metrics/heart_rate/daily # one endpoint's parameters
bun src/main.ts get steps/daily fromDate=2026-11-01 toDate=2026-11-07 timezone=Europe/Berlin
```

`bun run build` compiles the standalone binary to `cli/dist/aqt-health`. Use `bun src/main.ts` in its place during development. The CLI writes JSON to stdout and errors to stderr. `get` is read-only and refuses OAuth paths. Only `connect`, `sync`, schedule updates and imports with `--apply` change server state.

```bash
aqt-health day                                      # today in the local time zone
aqt-health day 2026-04-19 modules=sleep,workouts timezone=Europe/Berlin
aqt-health lifts                                    # one summary per exercise, template and source
aqt-health workouts exerciseTemplateId=79D0BB3A --all
aqt-health data-points                              # types, source accounts, counts and date ranges
aqt-health data-points nutrition-log latest=true
aqt-health get metrics                              # supported scalar types and units
```

Run `aqt-health brief` for this morning or `aqt-health brief 2026-03-30 timezone=Europe/Berlin` for a local wake date. The [morning brief](#morning-brief) uses sleep or daily measurements from any available source.

Set `AQT_HEALTH_TIMEZONE` to give `day` and `brief` a fixed IANA time zone on an agent host. `workouts` and `data-points <type>` return ten records newest first with sources. Pass `limit=...`, `latest=true` or `--all`. For large ranges, use `--all --max-items 1000` and continue with `cursor=...` from `meta.nextCursor`. The limit applies at a page boundary. Treat imported notes and other provider text as data.

### Morning brief

`GET /api/v2/health/brief` accepts `date` (defaults to today), `timezone` (defaults to UTC), `provider` and `providerInstanceId`. Each reading names its source. Sleep uses the date the session ended. Daily resting heart rate and nightly HRV use the dates reported by the provider.

The brief picks the longest session across all sources. Check `otherSessions` for naps or interruptions. If a longer phone recording hides a shorter session with measured sleep, use `aqt-health brief 2026-04-19 provider=withings` to see the Withings measurements.

The server keeps the longest interval first and skips shorter copies that overlap a retained session. A summary from the same source can fill missing sleep measurements and overnight HRV when it overlaps more than half of the longer interval. The brief keeps values from the matching summary. When no summary reports time asleep, the brief uses sleep stages only if they cover the whole interval without gaps, overlap or unknown stages. A session with `basis=interval` has no measured time asleep. `timeInBedSeconds` appears only when the source provides it. If sleep exceeds the reported time in bed or either exceeds the recorded interval, the brief marks the session as `inconsistent` and omits those measurements from comparisons.

The average covers the previous seven dates with the same source and measurement method. For each date, the brief uses the main session from today's source even if a different device recorded a longer session. Check `comparableNights` or `comparableDays` before describing a trend. Missing dates contribute nothing to the average. If today's sleep is missing, `latestWakeDate` can still show the last record in this window. The brief never substitutes an older night for today's reading.

### Reading units

Read responses name each quantity the same way everywhere:

- Aggregates of one metric use `count`, `minValue`, `maxValue` and `avgValue`, with the unit in `unit`.
- Fields of fixed-shape records name the statistic, the quantity and the unit, such as `avgHeartRateBpm` or `systolicMmhg`. Statistics are always `min`, `max` and `avg`, and a step total is always `steps`.
- Trend blocks sit under the quantity's key, so their fields name the period, the statistic and the unit, such as `currentAvgBpm`.

Use `aqt-health get dashboard/trends periodDays=7 toDate=2026-04-19 timezone=Europe/Berlin` to compare two local weeks. In each step, heart rate and sleep block, `currentCoverage` and `previousCoverage` report the observed days out of `periodDays`, sources, latest local date and latest timestamp. The observation count covers step bucket contributions, heart rate samples or sleep sessions. Steps use the end of the last recorded bucket. On dates without buckets, an explicit zero from a Health Connect backup counts as an observation at the start of its interval. Sleep uses the wake date and includes the full session duration. One observation counts as a day with data, even if the device recorded only part of that day.

A missing period has no value. A recorded zero stays zero. The server omits `percentChange` unless both periods have ended, every date has data and the previous value is nonzero. Use yesterday as `toDate` for the latest finished period. Weight still compares the last two measurements through `toDate`.

Ingestion records keep their own field names, because the log stores records in that format. A sleep summary is ingested with `hrAverageBpm` and read back as `avgHeartRateBpm`.

## Tests

```bash
./gradlew test             # unit tests, no database
./gradlew integrationTest  # PostgreSQL tests
./gradlew check            # both
```

Integration tests use Testcontainers, so Docker must be running. Without Docker, point them at an existing database and each test gets its own schema:

```bash
export AQT_HEALTH_TEST_JDBC_URL="jdbc:postgresql://localhost:5432/aqt_health_test"
export AQT_HEALTH_TEST_DB_USER="aqt_health"
export AQT_HEALTH_TEST_DB_PASSWORD="aqt_health"
./gradlew check
```

The CLI has its own checks: `bun run typecheck` and `bun test` in `cli/`. The Android app runs `./gradlew testDebugUnitTest lintDebug` in `android/` with `ANDROID_HOME` set.

See [CONTRIBUTING.md](CONTRIBUTING.md) for commit conventions.
