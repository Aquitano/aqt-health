#!/usr/bin/env bash
# Installs the socket-activated aqt-health units for one deploy directory, the
# directory that holds docker-compose.deploy.yml and .env, then enables the
# socket, the wake timer and the nightly backup. The backup runs backup.sh from
# beside this script, so keep the directory this script is in.
#
#   deploy/install.sh [--user] <deploy-dir>
#
# AQT_HEALTH_API_PORT (default 8080) is the port clients call, where the socket
# listens. AQT_HEALTH_APP_PORT (default 8081) is the loopback port the app
# container publishes behind the socket. Each comes from the environment, else
# from <deploy-dir>/.env. --user installs into the calling user's systemd
# instance instead of the system one.
set -euo pipefail

mode=system
if [[ ${1:-} == --user ]]; then
  mode=user
  shift
fi
deploy_dir=$(realpath "${1:?usage: deploy/install.sh [--user] <deploy-dir>}")
[[ -f $deploy_dir/docker-compose.deploy.yml ]] || {
  echo "$deploy_dir has no docker-compose.deploy.yml" >&2
  exit 2
}

setting() {
  local value=${!1:-}
  if [[ -z $value ]]; then
    value=$(sed -n "s/^$1=//p" "$deploy_dir/.env" 2>/dev/null | tail -n 1 | sed -E 's/[[:space:]]+#.*$//')
    if [[ $value == \"*\" || $value == \'*\' ]]; then value=${value:1:-1}; fi
  fi
  printf '%s' "${value:-$2}"
}
api_port=$(setting AQT_HEALTH_API_PORT 8080)
app_port=$(setting AQT_HEALTH_APP_PORT 8081)
[[ $api_port != "$app_port" ]] || {
  echo "AQT_HEALTH_API_PORT and AQT_HEALTH_APP_PORT are both $api_port. The socket listens on the first and the app container publishes the second, so they must differ." >&2
  exit 2
}
project=$(cd "$deploy_dir" && docker compose -f docker-compose.deploy.yml config | sed -n 's/^name: //p')

if [[ $mode == user ]]; then
  systemctl=(/usr/bin/systemctl --user)
  unit_dir=${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user
else
  systemctl=(/usr/bin/systemctl)
  unit_dir=/etc/systemd/system
fi

source_dir=$(dirname "$(realpath "$0")")
mkdir -p "$unit_dir"
for unit in "$source_dir"/systemd/aqt-health*; do
  sed -e "s|@DEPLOY_DIR@|$deploy_dir|g" \
    -e "s|@SOURCE_DIR@|$source_dir|g" \
    -e "s|@API_PORT@|$api_port|g" \
    -e "s|@APP_PORT@|$app_port|g" \
    -e "s|@CONTAINER@|$project-app|g" \
    -e "s|@SYSTEMCTL@|${systemctl[*]}|g" \
    "$unit" >"$unit_dir/$(basename "$unit")"
done

"${systemctl[@]}" daemon-reload
"${systemctl[@]}" enable --now aqt-health-proxy.socket aqt-health-wake.timer aqt-health-backup.timer
# A rerun with a new port takes effect only once the socket restarts, and systemd
# refuses to start a socket while the proxy it triggered still runs. Stopping the
# app stops the proxy too, through BindsTo.
"${systemctl[@]}" stop aqt-health.service
"${systemctl[@]}" restart aqt-health-proxy.socket
echo "Installed the units into $unit_dir: clients call 127.0.0.1:$api_port, the app listens on 127.0.0.1:$app_port"
