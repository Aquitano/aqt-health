#!/usr/bin/env bash
# Backs up the database of a deploy directory, and proves that the backup can be
# restored by restoring it into a scratch database.
#
#   deploy/backup.sh <deploy-dir>
#
# Dumps go to <deploy-dir>/backups, which keeps the last 14. With a backup.env in
# the deploy directory, as described in deploy/backup.env.example, restic also
# copies each dump to a repository on another machine.
set -euo pipefail

deploy_dir=$(realpath "${1:?usage: deploy/backup.sh <deploy-dir>}")
cd "$deploy_dir"
umask 077

readonly keep=14 scratch=aqt_health_restore_check
readonly restic_image=restic/restic:0.18.1

setting() { [[ ! -f backup.env ]] || sed -n "s/^$1=//p" backup.env | tail -n 1; }
heartbeat=$(setting AQT_HEALTH_BACKUP_HEARTBEAT_URL)
report() { [[ -z $heartbeat ]] || curl --retry 3 --max-time 30 -fsS -o /dev/null "$heartbeat$1" || true; }

postgres() { docker compose -f docker-compose.deploy.yml exec -T postgres "$@"; }
finish() {
  local status=$?
  rm -f backups/*.partial
  postgres dropdb -U aqt_health --if-exists "$scratch" >/dev/null 2>&1 || true
  if ((status == 0)); then report ""; else report /fail; fi
}
trap finish EXIT
# Without this, a backup that is stopped ends with status 0.
trap 'exit 143' TERM INT HUP

mkdir -p backups
previous=$(find backups -name 'aqt-health-*.dump' | sort | tail -n 1)
dump=backups/aqt-health-$(date -u +%Y%m%dT%H%M%SZ).dump
postgres pg_dump -U aqt_health -Fc aqt_health >"$dump.partial"

postgres dropdb -U aqt_health --if-exists "$scratch"
postgres createdb -U aqt_health "$scratch"
postgres pg_restore -U aqt_health -d "$scratch" --exit-on-error <"$dump.partial"
restored=$(postgres psql -U aqt_health -d "$scratch" -v ON_ERROR_STOP=1 -tAc "
  SELECT (SELECT count(*) FROM batches) || ' batches, ' || (SELECT count(*) FROM samples) || ' samples, '
      || (SELECT count(*) FROM intervals) || ' intervals, ' || (SELECT count(*) FROM documents) || ' documents'")

size=$(stat -c %s "$dump.partial")
if [[ -n $previous ]] && ((size * 2 < $(stat -c %s "$previous"))); then
  # A database that lost its data must not push out the backups that still have it.
  echo "the dump has $size bytes, less than half of $previous. Move the older backups away if that is right" >&2
  exit 1
fi
mv "$dump.partial" "$dump"
echo "$dump: $size bytes, restored $restored"
find backups -name 'aqt-health-*.dump' | sort | head -n -$keep | xargs -r rm --

if [[ -n $(setting RESTIC_REPOSITORY) ]]; then
  restic() { docker run --rm --hostname aqt-health --env-file backup.env -v "$PWD/backups:/backups:ro" -v aqt-health-restic-cache:/root/.cache "$restic_image" "$@"; }
  restic cat config >/dev/null 2>&1 || restic init
  restic backup --quiet "/$dump"
  restic forget --quiet --prune --group-by host --keep-daily 14 --keep-weekly 8 --keep-monthly 24
  echo "copied to the restic repository"
else
  echo "no copy on another machine, because backup.env names no RESTIC_REPOSITORY" >&2
fi
