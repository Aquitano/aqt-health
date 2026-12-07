#!/usr/bin/env bash
# Installs the socket-activated aqt-health units for one deploy directory, the
# directory that holds docker-compose.deploy.yml and .env, then enables the
# socket and the wake timer.
#
#   deploy/install.sh [--user] <deploy-dir>
#
# AQT_HEALTH_PROXY_PORT (default 8080) is the port clients call, and
# AQT_HEALTH_API_PORT (default 8081) is the app container's port. Each comes
# from the environment, else from <deploy-dir>/.env. --user installs into the
# calling user's systemd instance instead of the system one.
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
  [[ -n $value ]] || value=$(sed -n "s/^$1=//p" "$deploy_dir/.env" 2>/dev/null | tail -n 1)
  printf '%s' "${value:-$2}"
}
proxy_port=$(setting AQT_HEALTH_PROXY_PORT 8080)
app_port=$(setting AQT_HEALTH_API_PORT 8081)
project=$(cd "$deploy_dir" && docker compose -f docker-compose.deploy.yml config | sed -n 's/^name: //p')

if [[ $mode == user ]]; then
  systemctl=(/usr/bin/systemctl --user)
  unit_dir=${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user
else
  systemctl=(/usr/bin/systemctl)
  unit_dir=/etc/systemd/system
fi

source_dir=$(dirname "$(realpath "$0")")/systemd
mkdir -p "$unit_dir"
for unit in "$source_dir"/aqt-health*; do
  sed -e "s|@DEPLOY_DIR@|$deploy_dir|g" \
    -e "s|@PROXY_PORT@|$proxy_port|g" \
    -e "s|@APP_PORT@|$app_port|g" \
    -e "s|@CONTAINER@|$project-app|g" \
    -e "s|@SYSTEMCTL@|${systemctl[*]}|g" \
    "$unit" >"$unit_dir/$(basename "$unit")"
done

"${systemctl[@]}" daemon-reload
"${systemctl[@]}" enable --now aqt-health-proxy.socket aqt-health-wake.timer
echo "Installed the units into $unit_dir: clients call 127.0.0.1:$proxy_port, the app listens on 127.0.0.1:$app_port"
