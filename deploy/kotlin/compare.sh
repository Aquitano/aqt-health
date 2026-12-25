#!/usr/bin/env bash
# Compares the daily numbers of the Kotlin server with those of this one, and prints the days that differ.
#
#   deploy/kotlin/compare.sh <directory of the Kotlin server> [first day] [last day]
#
# Without days it takes the 14 before today. It reads the ports and keys from both .env files, and only reads data.
# Needs curl and jq.
set -euo pipefail
old=$(realpath "${1:?usage: deploy/kotlin/compare.sh <directory of the Kotlin server> [first day] [last day]}")/.env
first=${2:-$(date -d '14 days ago' +%F)}
last=${3:-$(date -d yesterday +%F)}
new=$(dirname "$(realpath "$0")")/../../.env

setting() {
  local value
  value=$(sed -n "s/^$2=//p" "$1" | tail -n 1 | tr -d '\r')
  if [[ $value == \"*\" || $value == \'*\' ]]; then value=${value:1:-1}; fi
  printf '%s' "${value:-${3:-}}"
}
zone=$(setting "$new" AQT_HEALTH_TIMEZONE UTC)
# The keys go through a file descriptor, because everyone on the machine can read arguments.
read_api() {
  curl --max-time 120 -fsS -H @<(printf 'Authorization: Bearer %s' "$1") -G --data-urlencode "timezone=$zone" "${@:2}"
}
kotlin() {
  read_api "$(setting "$old" AQT_HEALTH_BOOTSTRAP_API_KEY)" -d "fromDate=$first" -d "toDate=$last" \
    "http://127.0.0.1:$(setting "$old" AQT_HEALTH_API_PORT 8080)/api/v2/$1"
}

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
kotlin steps/daily | jq '[.items[] | {date, name: "steps", value: .steps}]' >"$scratch/steps"
for metric in heart_rate weight; do
  kotlin "metrics/$metric/daily" | jq --arg name "$metric" '[.items[] | {date, name: $name, value: .avgValue}]' >"$scratch/$metric"
done
kotlin sleep/nights | jq '[.items[] | {date, name: "hours in bed", value: (.session.durationSeconds / 3600)}]
  | group_by(.date) | map(max_by(.value))' >"$scratch/sleep"
read_api "$(setting "$new" AQT_HEALTH_OWNER_KEY)" -d "first=$first" -d "last=$last" \
  "http://127.0.0.1:$(setting "$new" AQT_HEALTH_API_PORT 8080)/days" |
  jq '[.items[] | .date as $date
    | (.metrics | {steps, heart_rate, weight} | to_entries[] | select(.value) | {date: $date, name: .key, value}),
      (.sleep | select(.) | {date: $date, name: "hours in bed", value: ((.end | sub("\\.[0-9]+"; "") | fromdate) - (.start | sub("\\.[0-9]+"; "") | fromdate)) / 3600})]' \
    >"$scratch/new"

echo "$first to $last, days of $zone. Days that differ by more than 1%:"
jq -rs --slurpfile new "$scratch/new" '
  def round2: . * 100 | round / 100;
  (add | map(. + {server: "kotlin"})) + ($new[0] | map(. + {server: "rust"}))
  | map(select(.value != 0))
  | group_by([.name, .date])
  | map({name: .[0].name, date: .[0].date} + (map({(.server): .value}) | add))
  | map(. + {same: (.kotlin != null and .rust != null and ((.kotlin - .rust) | fabs) <= (.kotlin | fabs) * 0.01)})
  | (["", "date", "kotlin", "rust"], (.[] | select(.same | not) | [.name, .date, (.kotlin // "-" | if type == "number" then round2 else . end), (.rust // "-" | if type == "number" then round2 else . end)])),
    (group_by(.name)[] | [.[0].name, "same on", "\(map(select(.same)) | length) of \(length)", "days"])
  | @tsv' "$scratch"/{steps,heart_rate,weight,sleep} | awk -F'\t' '{printf "%-14s %-12s %12s %12s\n", $1, $2, $3, $4}'
