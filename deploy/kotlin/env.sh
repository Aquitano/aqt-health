#!/usr/bin/env bash
# Writes the .env of a trial next to the Kotlin server, from the settings of that server.
#
#   deploy/kotlin/env.sh <directory of the Kotlin server> [port]
#
# It keeps the clients registered at Google and Withings and the Hevy key, and makes new passwords and keys. The
# server listens on the port (default 8090) and stays up. Export of logs and metrics stays off.
set -euo pipefail
old=$(realpath "${1:?usage: deploy/kotlin/env.sh <directory of the Kotlin server> [port]}")/.env
port=${2:-8090}
cd "$(dirname "$(realpath "$0")")/../.."

[[ -r $old ]] || {
  echo "cannot read $old" >&2
  exit 2
}
[[ ! -e .env ]] || {
  echo "$PWD/.env exists already" >&2
  exit 2
}
setting() {
  local value
  value=$(sed -n "s/^$1=//p" "$old" | tail -n 1 | tr -d '\r')
  if [[ $value == \"*\" || $value == \'*\' ]]; then value=${value:1:-1}; fi
  printf '%s' "$value"
}

public_url=
for provider in GOOGLE WITHINGS; do
  callback=$(setting "AQT_HEALTH_${provider}_REDIRECT_URI")
  public_url=${public_url:-${callback%%/api/v2/*}}
done
[[ -n $public_url ]] || {
  echo "$old has no AQT_HEALTH_GOOGLE_REDIRECT_URI or AQT_HEALTH_WITHINGS_REDIRECT_URI to take the address from" >&2
  exit 2
}

umask 077
cat >.env <<END
AQT_HEALTH_API_TAG=sha-$(git rev-parse --short=7 HEAD)
AQT_HEALTH_ENV=production
AQT_HEALTH_DATABASE_PASSWORD=$(openssl rand -hex 32)
AQT_HEALTH_OWNER_KEY=$(openssl rand -hex 32)
AQT_HEALTH_ENCRYPTION_KEY=$(openssl rand -hex 32)
AQT_HEALTH_PUBLIC_URL=$public_url
AQT_HEALTH_TIMEZONE=Europe/Vienna
AQT_HEALTH_GOOGLE_CLIENT_ID=$(setting AQT_HEALTH_GOOGLE_CLIENT_ID)
AQT_HEALTH_GOOGLE_CLIENT_SECRET=$(setting AQT_HEALTH_GOOGLE_CLIENT_SECRET)
AQT_HEALTH_WITHINGS_CLIENT_ID=$(setting AQT_HEALTH_WITHINGS_CLIENT_ID)
AQT_HEALTH_WITHINGS_CLIENT_SECRET=$(setting AQT_HEALTH_WITHINGS_CLIENT_SECRET)
AQT_HEALTH_HEVY_API_KEY=$(setting AQT_HEALTH_HEVY_API_KEY)
AQT_HEALTH_API_PORT=$port
AQT_HEALTH_IDLE_EXIT_MINUTES=
AQT_HEALTH_RESTART=unless-stopped
END
echo "Wrote $PWD/.env. Register these addresses next to the ones that are there:"
echo "  Google:   $public_url/connections/google_health/callback"
echo "  Withings: $public_url/connections/withings/callback"
