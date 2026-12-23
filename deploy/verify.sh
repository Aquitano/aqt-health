#!/usr/bin/env bash
# Checks a socket-activated deployment end to end against the units that
# deploy/install.sh installed for <deploy-dir>:
#
#   1. With the app stopped, no app container runs.
#   2. Ten authenticated reads through the socket, each from a cold start, return
#      200 with no retry. It prints the seconds each one took.
#   3. A sync runs past the idle window and completes, although nobody waits for
#      it. The app then exits on its own with Result=success and NRestarts=0, and
#      its container is gone. Without a connected source this check is skipped.
#   4. Health probes every 0.2s across an idle exit, counting the ones that fail
#      and retrying each up to twice, 2s apart, like the CLI. Health does not
#      move the idle clock, so these probes cannot keep the app up.
#      An authenticated read would, and a loop of them never crosses an exit.
#
#   deploy/verify.sh [--user] [--skip-sync] <deploy-dir>
#
# It reads AQT_HEALTH_OWNER_KEY, AQT_HEALTH_IDLE_EXIT_MINUTES and
# AQT_HEALTH_API_PORT from the environment, else from <deploy-dir>/.env, and
# takes about three idle windows plus ten cold starts. Check 3 holds the sync
# open with a lock on batches, so syncs and pushes wait until the lock ends.
set -euo pipefail

mode=system
sync=yes
while [[ ${1:-} == --* ]]; do
  case $1 in
  --user) mode=user ;;
  --skip-sync) sync=no ;;
  *)
    echo "unknown option $1" >&2
    exit 2
    ;;
  esac
  shift
done
(($# == 1)) || {
  echo "usage: deploy/verify.sh [--user] [--skip-sync] <deploy-dir>" >&2
  exit 2
}
deploy_dir=$(realpath "$1")
cd "$deploy_dir"

# Like compose's ${NAME-default}: the environment wins over .env, and only an
# unset name falls back to the default, so an empty idle window stays empty.
setting() {
  if [[ -n ${!1+set} ]]; then
    printf '%s' "${!1}"
  elif grep -q "^$1=" .env 2>/dev/null; then
    local value
    value=$(sed -n "s/^$1=//p" .env | tail -n 1)
    if [[ $value == \"*\" || $value == \'*\' ]]; then value=${value:1:-1}; fi
    printf '%s' "$value"
  else
    printf '%s' "$2"
  fi
}
owner_key=$(setting AQT_HEALTH_OWNER_KEY "")
[[ -n $owner_key ]] || {
  echo "set AQT_HEALTH_OWNER_KEY" >&2
  exit 2
}
idle_minutes=$(setting AQT_HEALTH_IDLE_EXIT_MINUTES 10)
[[ -n $idle_minutes ]] || {
  echo "AQT_HEALTH_IDLE_EXIT_MINUTES is empty, so the app never exits when idle" >&2
  exit 2
}
idle_seconds=$((idle_minutes * 60))
base=http://127.0.0.1:$(setting AQT_HEALTH_API_PORT 8080)

if [[ $mode == user ]]; then
  systemctl=(systemctl --user)
else
  systemctl=(systemctl)
fi
compose=(docker compose -f docker-compose.deploy.yml)
project=$("${compose[@]}" config | sed -n 's/^name: //p')

failures=()
log() { printf '%s %s\n' "$(date +%T)" "$*"; }
fail() {
  log "FAIL $*"
  failures+=("$*")
}
unit() { "${systemctl[@]}" show aqt-health.service --property "$1" --value; }
app_containers() {
  docker ps --quiet --filter "label=com.docker.compose.project=$project" --filter "label=com.docker.compose.service=app"
}
no_app_container() { [[ -z $(app_containers) ]]; }
app_unit_down() { [[ $(unit ActiveState) =~ ^(inactive|failed)$ ]]; }
wait_for() {
  local deadline=$((SECONDS + $1))
  shift
  until "$@"; do
    ((SECONDS < deadline)) || return 1
    sleep 1
  done
}
sql() { "${compose[@]}" exec -T postgres psql -U aqt_health -d aqt_health -tAc "$1"; }
stop_app() {
  "${systemctl[@]}" stop aqt-health.service
  wait_for 60 no_app_container || fail "an app container still runs 60s after stopping aqt-health.service"
}
authenticated_read() {
  curl --max-time 60 -sS -o /dev/null -w '%{http_code} %{time_total}\n' \
    -H "Authorization: Bearer $owner_key" "$base/sources" || true
}

log "check 1: the app is stopped and no app container runs"
stop_app
log "app unit $(unit ActiveState), app containers: $(app_containers | wc -l)"

log "check 2: ten authenticated reads, each from a cold start"
for run in $(seq 1 10); do
  stop_app
  read -r code took < <(authenticated_read)
  log "cold read $run: HTTP $code in ${took}s"
  [[ $code == 200 ]] || fail "cold read $run returned HTTP $code"
done

sync_id=
if [[ $sync == yes ]]; then
  log "check 3: a sync that nobody waits for keeps the app up until it completes"
  stop_app
  hold_seconds=$((idle_seconds + 30))
  sql "BEGIN; LOCK TABLE batches IN ACCESS EXCLUSIVE MODE; SELECT pg_sleep($hold_seconds); COMMIT;" >/dev/null &
  lock_session=$!
  lock_held() {
    [[ $(sql "SELECT count(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation WHERE c.relname = 'batches' AND l.mode = 'AccessExclusiveLock' AND l.granted") == 1 ]]
  }
  wait_for 30 lock_held || fail "could not lock batches"
  sync_id=$(curl --max-time 60 -sS -X POST -H "Authorization: Bearer $owner_key" -H 'Content-Type: application/json' \
    -d '{}' "$base/syncs" | sed -n 's/^{"items":\[{"id":\([0-9]*\).*/\1/p')
  if [[ -z $sync_id ]]; then
    log "check 3: skipped, no source is connected"
    wait "$lock_session" || true
  fi
else
  log "check 3: skipped"
fi
if [[ -n $sync_id ]]; then
  invocation=$(unit InvocationID)
  log "sync $sync_id started, app invocation $invocation"
  sync_open() { [[ $(sql "SELECT count(*) FROM syncs WHERE status IN ('queued', 'running')") != 0 ]]; }
  syncs_finished() { ! sync_open; }
  wait_for $((hold_seconds + 600)) syncs_finished || fail "sync $sync_id did not finish"
  wait "$lock_session" || true
  sync_seconds=$(sql "SELECT round(extract(epoch FROM finished_at - created_at)) FROM syncs WHERE id = $sync_id")
  log "sync $sync_id: $(sql "SELECT status FROM syncs WHERE id = $sync_id") after ${sync_seconds}s"
  ((sync_seconds > idle_seconds)) || fail "the sync ran ${sync_seconds}s, not past the ${idle_seconds}s idle window"
  [[ $(unit InvocationID) == "$invocation" ]] || fail "the app restarted while the sync ran"
  wait_for $((idle_seconds + 60)) app_unit_down || fail "the app did not exit within the idle window after the sync"
  log "app unit $(unit ActiveState): Result=$(unit Result) NRestarts=$(unit NRestarts) ExecMainStatus=$(unit ExecMainStatus)"
  [[ $(unit Result) == success ]] || fail "app unit Result=$(unit Result)"
  [[ $(unit NRestarts) == 0 ]] || fail "app unit NRestarts=$(unit NRestarts)"
  wait_for 30 no_app_container || fail "the app container is still there after the idle exit"
fi

log "check 4: health probes every 0.2s across an idle exit"
stop_app
read -r code took < <(authenticated_read)
log "woke the app with a read: HTTP $code in ${took}s"
first_invocation=$(unit InvocationID)
probes=0
dropped=0
recovered=0
deadline=$((SECONDS + idle_seconds + 45))
while ((SECONDS < deadline)); do
  code=$(curl --max-time 60 -s -o /dev/null -w '%{http_code}' "$base/health" || true)
  probes=$((probes + 1))
  if [[ $code != 200 ]]; then
    dropped=$((dropped + 1))
    log "probe $probes: HTTP $code, app unit $(unit ActiveState)"
    for retry in 1 2; do
      sleep 2
      code=$(curl --max-time 60 -s -o /dev/null -w '%{http_code}' "$base/health" || true)
      log "probe $probes, retry $retry after 2s like the CLI: HTTP $code"
      if [[ $code == 200 ]]; then
        recovered=$((recovered + 1))
        break
      fi
    done
  fi
  sleep 0.2
done
last_invocation=$(unit InvocationID)
log "$probes probes, $dropped not 200, $recovered of those answered 200 within two retries"
[[ $first_invocation != "$last_invocation" ]] || fail "the app did not exit during the probe loop"
((recovered == dropped)) || fail "$((dropped - recovered)) probes still failed after two retries 2s apart"

if ((${#failures[@]})); then
  log "verify failed: ${#failures[@]} check(s)"
  exit 1
fi
log "verify passed"
