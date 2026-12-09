#!/usr/bin/env bash
# Checks a socket-activated deployment end to end against the units that
# deploy/install.sh installed for <deploy-dir>:
#
#   1. With the app stopped, no app container runs.
#   2. Ten authenticated reads through the socket, each from a cold start, return
#      200 with no retry. It prints the seconds each one took.
#   3. A replay started and abandoned by its client runs past the idle window and
#      completes. The app then exits on its own with Result=success and
#      NRestarts=0, and its container is gone.
#   4. Health probes every 0.2s across an idle exit, counting the ones that fail
#      and retrying each up to twice, 2s apart, like the CLI. Health does not
#      move the idle clock, so these probes cannot keep the app up.
#      An authenticated read would, and a loop of them never crosses an exit.
#
#   deploy/verify.sh [--user] [--skip-replay] <deploy-dir>
#
# It reads AQT_HEALTH_BOOTSTRAP_API_KEY, AQT_HEALTH_IDLE_EXIT_AFTER,
# AQT_HEALTH_API_PORT, AQT_HEALTH_DB_USER and POSTGRES_DB from the environment,
# else from <deploy-dir>/.env, and takes about three idle windows plus ten cold
# starts. Check 3 replays yesterday's projections and holds the replay open with
# a lock on ingestion_records, so ingestion requests wait until the lock ends.
# --skip-replay leaves check 3 out, for a deploy that is already taking data.
set -euo pipefail

mode=system
replay=yes
while [[ ${1:-} == --* ]]; do
  case $1 in
  --user) mode=user ;;
  --skip-replay) replay=no ;;
  *)
    echo "unknown option $1" >&2
    exit 2
    ;;
  esac
  shift
done
(($# == 1)) || {
  echo "usage: deploy/verify.sh [--user] [--skip-replay] <deploy-dir>" >&2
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
seconds() {
  case $1 in
  *h) echo $((${1%h} * 3600)) ;;
  *m) echo $((${1%m} * 60)) ;;
  *s) echo $((${1%s})) ;;
  *)
    echo "verify.sh reads an idle window such as 10m, 90s or 1h, not '$1'" >&2
    exit 2
    ;;
  esac
}

api_key=$(setting AQT_HEALTH_BOOTSTRAP_API_KEY "")
[[ -n $api_key ]] || {
  echo "set AQT_HEALTH_BOOTSTRAP_API_KEY" >&2
  exit 2
}
idle_window=$(setting AQT_HEALTH_IDLE_EXIT_AFTER 10m)
[[ -n $idle_window ]] || {
  echo "AQT_HEALTH_IDLE_EXIT_AFTER is empty, so the app never exits when idle" >&2
  exit 2
}
idle_seconds=$(seconds "$idle_window")
base=http://127.0.0.1:$(setting AQT_HEALTH_API_PORT 8080)
db_user=$(setting AQT_HEALTH_DB_USER aqt_health)
db_name=$(setting POSTGRES_DB aqt_health)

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
sql() { "${compose[@]}" exec -T postgres psql -U "$db_user" -d "$db_name" -tAc "$1"; }
stop_app() {
  "${systemctl[@]}" stop aqt-health.service
  wait_for 60 no_app_container || fail "an app container still runs 60s after stopping aqt-health.service"
}
authenticated_read() {
  curl --max-time 60 -sS -o /dev/null -w '%{http_code} %{time_total}\n' \
    -H "Authorization: Bearer $api_key" "$base/api/v2/providers" || true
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

if [[ $replay == yes ]]; then
  log "check 3: an abandoned replay keeps the app up until it completes"
  stop_app
  hold_seconds=$((idle_seconds + 30))
  sql "BEGIN; LOCK TABLE ingestion_records IN ACCESS EXCLUSIVE MODE; SELECT pg_sleep($hold_seconds); COMMIT;" >/dev/null &
  lock_session=$!
  lock_held() {
    [[ $(sql "SELECT count(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation WHERE c.relname = 'ingestion_records' AND l.mode = 'AccessExclusiveLock' AND l.granted") == 1 ]]
  }
  wait_for 30 lock_held || fail "could not lock ingestion_records"
  yesterday=$(date -u -d yesterday +%F)
  job_id=$(curl --max-time 60 -sS -X POST -H "Authorization: Bearer $api_key" -H 'Content-Type: application/json' \
    -d "{\"scope\":\"projections\",\"fromDate\":\"$yesterday\",\"toDate\":\"$yesterday\"}" \
    "$base/api/v2/admin/replay" | sed -n 's/.*"jobId":"\([^"]*\)".*/\1/p')
  invocation=$(unit InvocationID)
  log "replay $job_id started by a client that has now gone, app invocation $invocation"
  job_finished() { [[ $(sql "SELECT status FROM replay_jobs WHERE id = '$job_id'") =~ ^(completed|failed)$ ]]; }
  wait_for $((hold_seconds + 60)) job_finished || fail "replay $job_id did not finish"
  wait "$lock_session" || true
  log "replay row: $(sql "SELECT status, created_at, finished_at, round(extract(epoch FROM finished_at - created_at)) || 's' FROM replay_jobs WHERE id = '$job_id'")"
  job_seconds=$(sql "SELECT round(extract(epoch FROM finished_at - created_at)) FROM replay_jobs WHERE id = '$job_id'")
  ((job_seconds > idle_seconds)) || fail "replay ran ${job_seconds}s, not past the ${idle_seconds}s idle window"
  [[ $(sql "SELECT status FROM replay_jobs WHERE id = '$job_id'") == completed ]] || fail "replay $job_id did not complete"
  [[ $(unit InvocationID) == "$invocation" ]] || fail "the app restarted while the replay ran"
  wait_for $((idle_seconds + 60)) app_unit_down || fail "the app did not exit within the idle window after the replay"
  log "app unit $(unit ActiveState): Result=$(unit Result) NRestarts=$(unit NRestarts) ExecMainStatus=$(unit ExecMainStatus)"
  [[ $(unit Result) == success ]] || fail "app unit Result=$(unit Result)"
  [[ $(unit NRestarts) == 0 ]] || fail "app unit NRestarts=$(unit NRestarts)"
  wait_for 30 no_app_container || fail "the app container is still there after the idle exit"
  log "app containers after the idle exit: $(app_containers | wc -l)"
else
  log "check 3: skipped"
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
  code=$(curl --max-time 60 -s -o /dev/null -w '%{http_code}' "$base/api/v2/admin/health" || true)
  probes=$((probes + 1))
  if [[ $code != 200 ]]; then
    dropped=$((dropped + 1))
    log "probe $probes: HTTP $code, app unit $(unit ActiveState)"
    for retry in 1 2; do
      sleep 2
      code=$(curl --max-time 60 -s -o /dev/null -w '%{http_code}' "$base/api/v2/admin/health" || true)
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
