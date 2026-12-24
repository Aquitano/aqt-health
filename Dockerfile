# CI caches this stage on its own, because everything after it changes with every commit.
FROM eclipse-temurin:25-jdk-alpine AS dependencies

WORKDIR /app

COPY gradlew gradle.properties settings.gradle.kts build.gradle.kts ./
COPY gradle/ gradle/

RUN chmod +x ./gradlew

# Without sources this only downloads Gradle and the jars the build needs.
RUN ./gradlew shadowJar --no-daemon

FROM dependencies AS builder

COPY src/ src/

RUN ./gradlew shadowJar \
    -x test \
    -x integrationTest \
    --no-daemon

# An AOT cache only loads on the JVM build that wrote it, so training and runtime share this stage.
FROM eclipse-temurin:25-jre-alpine AS jre

# Records a steady-state start, one ingest and a few reads against a throwaway PostgreSQL into an
# AOT cache (JEP 483/514/515), so a production start maps those classes instead of loading them.
FROM jre AS aot-training

RUN apk add --no-cache curl postgresql17 postgresql17-client postgresql17-contrib

WORKDIR /app

COPY --from=builder /app/build/libs/*-all.jar app.jar

RUN <<'EOF'
set -eu
mkdir -p /run/postgresql && chown postgres:postgres /run/postgresql
su postgres -c 'initdb -D /tmp/pgdata -U aqt_health --auth=trust >/dev/null'
su postgres -c 'pg_ctl -D /tmp/pgdata -o "-c listen_addresses=127.0.0.1" -w start >/dev/null'
createdb -h 127.0.0.1 -U aqt_health aqt_health
export AQT_HEALTH_JDBC_URL=jdbc:postgresql://127.0.0.1:5432/aqt_health
export AQT_HEALTH_BOOTSTRAP_API_KEY=aot-training
export AQT_HEALTH_LOG_FORMAT=json
start_app() {
  # Nothing is left to drain here, so skip the ten seconds a production stop waits.
  java "$@" -jar app.jar -P:ktor.deployment.shutdownGracePeriod=0 &
  pid=$!
  tries=600
  until curl -fsS -o /dev/null http://127.0.0.1:8080/api/v2/admin/health 2>/dev/null; do
    kill -0 "$pid" 2>/dev/null || { echo "app exited before it became healthy" >&2; exit 1; }
    tries=$((tries - 1))
    [ "$tries" -gt 0 ] || { echo "app not healthy after 120s" >&2; exit 1; }
    sleep 0.2
  done
}
stop_app() {
  kill -TERM "$pid"
  wait "$pid" || true
}
# The first start applies the migrations, so the recorded start sees an up-to-date schema. A fixed
# heap keeps compressed oops on whatever the build host's RAM, since a cache trained without them
# is rejected at runtime.
start_app -Xmx1g
stop_app
start_app -Xmx1g -XX:AOTCacheOutput=app.aot
auth='Authorization: Bearer aot-training'
curl -fsS -o /dev/null -H "$auth" -H 'Content-Type: application/json' \
  http://127.0.0.1:8080/api/v2/ingestion/batches --data @- <<'JSON'
{"provider":"withings","providerInstanceId":"withings:training","batchExternalId":"aot-training","ingestedAt":"2026-04-02T08:15:30Z","sourcePayload":{},"records":[
{"type":"step_interval","providerRecordId":"steps-1","startAt":"2026-04-02T07:00:00Z","endAt":"2026-04-02T08:00:00Z","steps":1200},
{"type":"sleep_session","providerRecordId":"sleep-1","startAt":"2026-04-01T22:30:00Z","endAt":"2026-04-02T06:30:00Z","stages":[{"stage":"deep","startAt":"2026-04-01T23:00:00Z","endAt":"2026-04-01T23:45:00Z"}]},
{"type":"scalar","providerRecordId":"weight-1","measuredAt":"2026-04-02T06:50:00Z","metricType":"weight","value":78.4,"unit":"kg"},
{"type":"scalar","providerRecordId":"hr-1","measuredAt":"2026-04-02T08:05:00Z","metricType":"heart_rate","value":62.0,"unit":"bpm","context":"resting"}]}
JSON
for path in \
  '/api/v2/dashboard/summary?fromDate=2026-04-01&toDate=2026-04-07' \
  '/api/v2/dashboard/trends' \
  '/api/v2/health/day?date=2026-04-02' \
  '/api/v2/steps/daily?fromDate=2026-04-01&toDate=2026-04-07' \
  '/api/v2/sleep/nights?fromDate=2026-04-01&toDate=2026-04-07' \
  '/api/v2/metrics' \
  '/api/v2/providers/status'; do
  curl -fsS -o /dev/null -H "$auth" "http://127.0.0.1:8080$path"
done
stop_app
su postgres -c 'pg_ctl -D /tmp/pgdata -w stop >/dev/null'
test -s app.aot
EOF

# Runtime stage
FROM jre

RUN apk add --no-cache curl \
    && addgroup -S appgroup \
    && adduser -S appuser -G appgroup

WORKDIR /app

# The cache is tied to the jar it was trained on, so both come from the training stage.
COPY --from=aot-training /app/app.jar /app/app.aot ./

USER appuser

EXPOSE 8080

ENV JAVA_OPTS="-XX:MaxRAMPercentage=75.0"

HEALTHCHECK --interval=30s --timeout=5s --start-period=60s --retries=3 \
  CMD curl -fsS http://127.0.0.1:8080/api/v2/admin/health || exit 1

# The cache and C1-only sit outside JAVA_OPTS so overriding it keeps them. C1 only: C2 compiles burn
# most of a start's CPU, and a process that exits when idle rarely runs long enough to earn them back.
ENTRYPOINT ["sh", "-c", "exec java -XX:AOTCache=app.aot -XX:TieredStopAtLevel=1 $JAVA_OPTS -jar app.jar"]
