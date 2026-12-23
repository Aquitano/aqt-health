#!/usr/bin/env bash
# Starts the image aqt-health-api:local with an empty database and the demo
# provider, and uses it through the CLI like an agent would.
set -euo pipefail
cd "$(dirname "$(realpath "$0")")/.."

export COMPOSE_PROJECT_NAME=aqt-health-smoke
export AQT_HEALTH_API_PORT=${AQT_HEALTH_API_PORT:-18080} AQT_HEALTH_DATABASE_PORT=${AQT_HEALTH_DATABASE_PORT:-15432}
export AQT_HEALTH_URL=http://localhost:$AQT_HEALTH_API_PORT AQT_HEALTH_API_KEY=local-dev-key

finish() {
  local status=$?
  ((status == 0)) || docker compose logs app
  docker compose down --volumes --timeout 5
}
trap finish EXIT
docker compose up --detach --wait --no-build

(cd cli && bun install --frozen-lockfile --silent)
aqt() { bun cli/src/main.ts "$@"; }
expect() {
  local about=$1 test=$2
  shift 2
  aqt "$@" | jq --exit-status "$test" >/dev/null || {
    echo "FAILED: $about (aqt-health $*)" >&2
    exit 1
  }
  echo "ok: $about"
}

sync=$(aqt sync demo | jq '.items[0].id')
for _ in $(seq 60); do
  [[ $(aqt syncs "$sync" | jq -r .status) =~ ^(queued|running)$ ]] || break
  sleep 1
done
expect "the demo account synced" '.status == "succeeded"' syncs "$sync"
expect "every day has steps and sleep" '[.items[] | select(.metrics.steps and .sleep)] | length >= 28' days
expect "the brief knows last night" '.sleep != null' brief
expect "a metric adds up by day" '.points | length > 20' metric steps
expect "workouts are listed" '.items | length > 0' workouts
