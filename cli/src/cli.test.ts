import { Database } from "bun:sqlite";
import { afterAll, describe, expect, test } from "bun:test";
import { zipSync } from "fflate";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { run } from "./cli";
import { healthConnectBatches } from "./health-connect";

const API_KEY = "test-key";
const seen: URL[] = [];
const uploads: unknown[] = [];

const server = Bun.serve({
  port: 0,
  async fetch(request) {
    const url = new URL(request.url);
    seen.push(url);
    if (request.headers.get("authorization") !== `Bearer ${API_KEY}`) {
      return Response.json({ error: { code: "unauthorized", message: "missing API key" } }, { status: 401 });
    }
    const cursor = url.searchParams.get("cursor");
    switch (url.pathname) {
      case "/api/v2/workouts":
      case "/api/v2/workouts/exercises":
      case "/api/v2/workouts/progress":
      case "/api/v2/data-points":
      case "/api/v2/data-points/catalog":
        return Response.json({ items: [], meta: { count: 0 } });
      case "/api/v2/providers/hevy/accounts":
        return Response.json({ accounts: [] });
      case "/api/v2/providers/google-health/oauth/start":
        return Response.json({ authorizationUrl: "https://accounts.example.test" });
      case "/api/v2/admin/agent-keys":
      case "/api/v2/admin/agent-keys/42":
      case "/api/v2/providers/hevy/sync-jobs":
      case "/api/v2/providers/hevy/accounts/hevy-me/scheduled-sync":
        return Response.json({ method: request.method, payload: request.body && await request.json(), key: request.headers.get("idempotency-key") });
      case "/api/v2/ingestion/batches":
        uploads.push(await request.json());
        return Response.json({ duplicateBatch: false, ingestionRecordsStored: 1 });
      case "/api/v2/steps/daily":
        return cursor === null
          ? Response.json({ items: [{ steps: 1 }, { steps: 2 }], meta: { count: 2, nextCursor: "page-2" } })
          : Response.json({ items: [{ steps: 3 }], meta: { count: 1 } });
      case "/api/v2/metrics/heart_rate":
        return Response.json({ items: [{ value: 60 }], meta: { count: 1, nextCursor: "same" } });
      case "/api/v2/moved":
        return Response.redirect("/api/v2/redirect-target", 302);
      case "/api/v2/health/day":
      case "/api/v2/health/brief":
        return Response.json({ date: "2026-11-10", steps: { steps: 1 } });
      case "/api/v2/gateway":
        return Response.json({ message: "Service unavailable" }, { status: 503 });
      case "/api/v2/sleep/nights":
        return Response.json(
          { error: { code: "validation_failed", message: "unknown_parameter: fromdate" } },
          { status: 400 },
        );
      case "/openapi":
        return Response.json({
          paths: {
            "/api/v2/steps/daily": {
              get: { summary: "List daily step summaries", parameters: [{ name: "date", in: "query" }] },
            },
            "/api/v2/metrics/{metricType}/daily": {
              get: {
                summary: "Daily aggregates of one metric",
                parameters: [{ name: "metricType", in: "path", required: true, schema: { type: "string" } }],
              },
            },
            "/api/v2/reports/{id}.json": { get: { summary: "One report" } },
            "/api/v2/providers/{providerCode}/oauth/callback": { get: { summary: "OAuth callback" } },
            "/api/v2/ingestion/batches": { post: { summary: "Ingest a batch" } },
          },
        });
      default:
        return Response.json({ error: { code: "not_found", message: url.pathname } }, { status: 404 });
    }
  },
});
afterAll(() => server.stop());

const truncatedResponses: Record<string, string> = {
  "/api/v2/dropped": "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 100\r\n\r\n",
  "/api/v2/moved-dropped": "HTTP/1.1 302 Found\r\nlocation: /api/v2/redirect-target\r\ncontent-length: 100\r\n\r\n",
};
const truncatingServer = Bun.listen({
  hostname: "127.0.0.1",
  port: 0,
  socket: {
    data(socket, data) {
      const path = data.toString().split(" ")[1] ?? "";
      socket.write(`${truncatedResponses[path] ?? "HTTP/1.1 404 Not Found\r\ncontent-length: 100\r\n\r\n"}{"items":[`);
      socket.end();
    },
  },
});
afterAll(() => truncatingServer.stop(true));
const truncatingUrl = `http://127.0.0.1:${truncatingServer.port}`;

let connectionsToDroppingServer = 0;
const droppingServer = Bun.listen({
  hostname: "127.0.0.1",
  port: 0,
  socket: {
    open() {
      connectionsToDroppingServer += 1;
    },
    data(socket) {
      if (connectionsToDroppingServer > 2) {
        socket.write('HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 13\r\n\r\n{"steps":42}\n');
      }
      socket.end();
    },
  },
});
afterAll(() => droppingServer.stop(true));

async function cliAt(baseUrl: string, ...argv: string[]) {
  let stdout = "";
  let stderr = "";
  const env = { AQT_HEALTH_URL: baseUrl, AQT_HEALTH_API_KEY: API_KEY };
  const exitCode = await run(argv, env, { out: (text) => (stdout += text), err: (text) => (stderr += text) });
  const parse = (text: string): unknown => (text ? JSON.parse(text) : undefined);
  return { exitCode, json: parse(stdout), error: parse(stderr) };
}
const cli = (...argv: string[]) => cliAt(server.url.href, ...argv);

test("shortcuts attach sources and keep latest compatible with the server", async () => {
  expect((await cli("workouts", "exercise=Bench press", "latest=true")).exitCode).toBe(0);
  expect(seen.at(-1)?.search).toBe("?exercise=Bench+press&latest=true&includeSource=true");
  expect((await cli("data-points", "speed", "latest=TRUE")).exitCode).toBe(0);
  expect(seen.at(-1)?.searchParams.has("limit")).toBe(false);
  expect(seen.at(-1)?.searchParams.has("order")).toBe(false);
  await cli("workouts", "latest=FALSE", "latest=TRUE");
  expect(seen.at(-1)?.search).toBe("?latest=FALSE&latest=TRUE&includeSource=true&order=desc&limit=10");
  await cli("day", "2026-03-29", "timezone=Europe/Berlin");
  expect(seen.at(-1)?.searchParams.get("date")).toBe("2026-03-29");
  expect((await cli("brief", "2026-03-29", "timezone=Europe/Berlin")).exitCode).toBe(0);
  expect(seen.at(-1)?.pathname).toBe("/api/v2/health/brief");
  expect(Object.fromEntries(seen.at(-1)!.searchParams)).toEqual({ date: "2026-03-29", timezone: "Europe/Berlin" });
  await cli("data-points");
  expect(seen.at(-1)?.pathname).toBe("/api/v2/data-points/catalog");
  await cli("lifts", "bench press");
  expect(seen.at(-1)?.searchParams.get("exercise")).toBe("bench press");
});

test("progress narrows exercise histories by name or template", async () => {
  expect((await cli("progress", "bench press", "provider=hevy")).exitCode).toBe(0);
  expect(seen.at(-1)?.pathname).toBe("/api/v2/workouts/progress");
  expect(seen.at(-1)?.search).toBe("?provider=hevy&exercise=bench+press&includeSource=true");
  await cli("progress", "exerciseTemplateId=bench", "limit=4");
  expect(seen.at(-1)?.search).toBe("?exerciseTemplateId=bench&limit=4&includeSource=true");
});

test("sync submits a typed idempotent job and schedule only writes with parameters", async () => {
  expect((await cli("connect", "google-health")).json).toEqual({ authorizationUrl: "https://accounts.example.test" });
  expect((await cli("connect", "hevy")).exitCode).toBe(2);
  const { json } = await cli("sync", "hevy", "dataTypes=workouts", "pageSize=8");
  expect(json).toMatchObject({ method: "POST", payload: { dataTypes: ["workouts"], pageSize: 8 }, key: expect.any(String) });
  expect((await cli("schedule", "hevy")).json).toMatchObject({ method: "GET" });
  expect((await cli("schedule", "hevy", "enabled=false")).json).toMatchObject({ method: "PUT", payload: { enabled: false } });
  expect((await cli("schedule", "hevy", "enabled=true", "cadenceMinutes=60")).json)
    .toMatchObject({ method: "PUT", payload: { enabled: true, cadenceMinutes: 60 } });
  expect((await cli("sync", "hevy/../other")).exitCode).toBe(2);
  expect((await cli("schedule", "hevy", "enabled=1")).exitCode).toBe(2);
});

test("agent keys are issued by name and revoked by ID", async () => {
  expect((await cli("agent-key", "create", "sleep")).json).toMatchObject({ method: "POST", payload: { name: "sleep" } });
  expect((await cli("agent-key", "list")).json).toMatchObject({ method: "GET" });
  expect((await cli("agent-key", "revoke", "42")).json).toMatchObject({ method: "DELETE" });
  expect(seen.at(-1)?.pathname).toBe("/api/v2/admin/agent-keys/42");
  expect((await cli("agent-key", "revoke", "sleep")).exitCode).toBe(2);
  expect((await cli("agent-key", "create", "sleep", "--all")).exitCode).toBe(2);
});

test("Health Connect keeps record IDs stable across imports and gives each upload a new retry key", async () => {
  const dir = mkdtempSync(join(tmpdir(), "aqt-health-test-"));
  try {
    const file = join(dir, "health_connect_export.db");
    const db = new Database(file, { create: true });
    db.exec(`
      CREATE TABLE application_info_table (row_id INTEGER PRIMARY KEY, package_name TEXT);
      INSERT INTO application_info_table VALUES (1, 'example.app');
      CREATE TABLE exercise_session_record_table (row_id INTEGER PRIMARY KEY, uuid BLOB, app_info_id INTEGER,
        start_time INTEGER, end_time INTEGER, title TEXT, exercise_type INTEGER);
      INSERT INTO exercise_session_record_table VALUES (5, X'0afe', 1, 1000, 90000, 'Legs', 81);
      CREATE TABLE exercise_segments_table (parent_key INTEGER REFERENCES exercise_session_record_table(row_id),
        segment_type INTEGER, repetitions_count INTEGER);
      INSERT INTO exercise_segments_table VALUES (5, 55, 10);
      CREATE TABLE steps_record_table (row_id INTEGER PRIMARY KEY, uuid BLOB, start_time INTEGER, end_time INTEGER, count INTEGER);
      INSERT INTO steps_record_table VALUES (1, X'aabb', 1000, 90000, 0);
      CREATE TABLE weight_record_table (row_id INTEGER PRIMARY KEY, uuid BLOB, time INTEGER, weight REAL);
      INSERT INTO weight_record_table VALUES (1, X'1234', 1000, 74500);
    `);
    db.close();
    const zip = join(dir, "backup.zip");
    await Bun.write(zip, zipSync({ "health_connect_export.db": await Bun.file(file).bytes() }));
    const before = seen.length;
    await expect(healthConnectBatches(zip, 1024).next()).rejects.toThrow("exceeds the ZIP import limit");
    expect((await cli("import-health-connect", zip)).json).toEqual({ preview: true, counts: { "exercise-session": 1, steps: 1, weight: 1 } });
    expect(seen.length).toBe(before);
    for (const backup of [zip, file]) {
      const result = await cli("import-health-connect", backup, "--apply");
      expect(result.json).toMatchObject({ batches: 3, stored: 3 });
    }
    expect(uploads[0]).toMatchObject({
      provider: "health_connect",
      records: [{
        type: "workout", providerRecordId: "exercise-session:0afe",
        details: { package_name: "example.app" },
        exercises: [{ title: "Squat", sets: [{ reps: 10 }] }],
      }],
    });
    expect(uploads[1]).toMatchObject({ records: [
      { type: "data_point", dataType: "steps", data: { count: 0 } },
      { type: "step_interval_deletion", providerRecordId: "steps:aabb:metric" },
    ] });
    expect(uploads[2]).toMatchObject({ records: [
      { type: "data_point", dataType: "weight", data: { weight: 74500 } },
      { type: "scalar", metricType: "weight", value: 74.5 },
    ] });
    const [first, , , repeated] = uploads as { batchExternalId: string; records: unknown[] }[];
    expect(repeated?.records).toEqual(first?.records);
    expect(repeated?.batchExternalId).toBeString();
    expect(repeated?.batchExternalId).not.toBe(first?.batchExternalId);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

describe("get", () => {
  test("sends name=value pairs as query parameters", async () => {
    const { exitCode, json } = await cli("get", "steps/daily", "fromDate=2026-11-01", "timezone=Europe/Berlin");

    expect(exitCode).toBe(0);
    expect(json).toMatchObject({ items: [{ steps: 1 }, { steps: 2 }] });
    expect(seen.at(-1)?.search).toBe("?fromDate=2026-11-01&timezone=Europe%2FBerlin");
  });

  test("--all follows nextCursor with the original parameters and merges the pages", async () => {
    const { json } = await cli("get", "/api/v2/steps/daily", "fromDate=2026-11-01", "--all");

    expect(json).toEqual({ items: [{ steps: 1 }, { steps: 2 }, { steps: 3 }], meta: { count: 3 } });
    expect(seen.at(-1)?.search).toBe("?fromDate=2026-11-01&cursor=page-2");
  });

  test("--all on an endpoint without pages says so", async () => {
    const { exitCode, error } = await cli("get", "health/day", "date=2026-11-10", "--all");

    expect(exitCode).toBe(1);
    expect(error).toMatchObject({ error: { code: "not_paged" } });
  });

  test("--all stops at --max-items and keeps the cursor that continues the read", async () => {
    const { json } = await cli("get", "steps/daily", "--all", "--max-items", "2");

    expect(json).toMatchObject({ meta: { count: 2, nextCursor: "page-2" } });
  });

  test("--all fails on a repeated cursor instead of looping", async () => {
    const { exitCode, error } = await cli("get", "metrics/heart_rate", "--all");

    expect(exitCode).toBe(1);
    expect(error).toMatchObject({ error: { code: "repeated_cursor" } });
  });

  test("--all fails when the server hands back the caller's starting cursor", async () => {
    const requestsBefore = seen.length;
    const { exitCode, error } = await cli("get", "metrics/heart_rate", "cursor=same", "--all", "--max-items", "2");

    expect(exitCode).toBe(1);
    expect(error).toMatchObject({ error: { code: "repeated_cursor" } });
    expect(seen.length).toBe(requestsBefore + 1);
  });

  test("a redirect is reported, not followed with the API key", async () => {
    const { exitCode, error } = await cli("get", "moved");

    expect(exitCode).toBe(1);
    expect(error).toMatchObject({ error: { code: "redirect", message: expect.stringContaining("/api/v2/redirect-target") } });
    expect(seen.at(-1)?.pathname).toBe("/api/v2/moved");
  });

  test("an API error is printed as the API's JSON with exit code 1", async () => {
    const { exitCode, json, error } = await cli("get", "sleep/nights", "fromdate=2026-11-01");

    expect(exitCode).toBe(1);
    expect(json).toBeUndefined();
    expect(error).toMatchObject({ error: { code: "validation_failed" } });
  });

  test("an --option that is not a CLI flag is a usage error that points to name=value", async () => {
    const { exitCode, error } = await cli("get", "steps/daily", "--fromDate", "2026-11-01");

    expect(exitCode).toBe(2);
    expect(JSON.stringify(error)).not.toContain("'--'");
    expect(error).toMatchObject({ error: { message: expect.stringContaining("name=value") } });
  });

  test("refuses OAuth endpoints, which change provider connections, however the path is written", async () => {
    const requestsBefore = seen.length;

    expect((await cli("get", "providers/google-health/oauth/callback", "code=x")).exitCode).toBe(2);
    expect((await cli("get", "providers\\google-health\\oauth\\start")).exitCode).toBe(2);
    expect((await cli("get", "providers/google-health/%6Fauth/start")).exitCode).toBe(2);
    expect(seen.length).toBe(requestsBefore);
  });

  test("refuses a path that climbs out of the base path, so it cannot reach OAuth past the check", async () => {
    const requestsBefore = seen.length;
    const longBase = new URL(`${"b".repeat(40)}/`, server.url).href;
    const { exitCode } = await cliAt(longBase, "get", "../../../api/v2/providers/google-health/oauth/start");

    expect(exitCode).toBe(2);
    expect(seen.length).toBe(requestsBefore);
  });

  test("a connection dropped while reading the body is a JSON error", async () => {
    const { exitCode, error } = await cliAt(truncatingUrl, "get", "dropped");

    expect(exitCode).toBe(1);
    expect(error).toMatchObject({ error: { code: "network_error" } });
  });

  test("a connection dropped before any response is retried twice", async () => {
    const { exitCode, json } = await cliAt(`http://127.0.0.1:${droppingServer.port}`, "get", "steps/daily");

    expect(exitCode).toBe(0);
    expect(json).toEqual({ steps: 42 });
    expect(connectionsToDroppingServer).toBe(3);
  }, 10_000);

  test("a redirect whose body is cut off is still reported as a redirect", async () => {
    const { exitCode, error } = await cliAt(truncatingUrl, "get", "moved-dropped");

    expect(exitCode).toBe(1);
    expect(error).toMatchObject({ error: { code: "redirect" } });
  });

  test("an error body without the API's envelope is wrapped in one", async () => {
    const { exitCode, error } = await cli("get", "gateway");

    expect(exitCode).toBe(1);
    expect(error).toEqual({ error: { code: "http_503", message: '{"message":"Service unavailable"}' } });
  });
});

describe("endpoints", () => {
  test("lists GET operations other than OAuth", async () => {
    const { json } = await cli("endpoints");

    expect(json).toEqual({
      endpoints: [
        { path: "/api/v2/steps/daily", summary: "List daily step summaries", parameters: ["date"] },
        { path: "/api/v2/metrics/{metricType}/daily", summary: "Daily aggregates of one metric", parameters: ["metricType"] },
        { path: "/api/v2/reports/{id}.json", summary: "One report", parameters: [] },
      ],
    });
  });

  test("resolves a concrete path to its template and describes its parameters", async () => {
    const { json } = await cli("endpoints", "metrics/heart_rate/daily");

    expect(json).toMatchObject({
      path: "/api/v2/metrics/{metricType}/daily",
      parameters: [{ name: "metricType", in: "path", required: true, schema: { type: "string" } }],
    });
  });

  test("literal characters in a template match only themselves", async () => {
    expect((await cli("endpoints", "reports/7.json")).json).toMatchObject({ path: "/api/v2/reports/{id}.json" });
    expect((await cli("endpoints", "reports/7xjson")).exitCode).toBe(2);
  });
});

test("a base URL that is not http or https is a usage error", async () => {
  let stderr = "";
  const env = { AQT_HEALTH_URL: "localhost:8080", AQT_HEALTH_API_KEY: API_KEY };
  const exitCode = await run(["get", "steps/daily"], env, { out: () => {}, err: (text) => (stderr += text) });

  expect(exitCode).toBe(2);
  expect(stderr).toContain("AQT_HEALTH_URL");
});

test("a base URL with an empty path segment is a usage error, so the API key never goes to another host", async () => {
  const requestsBefore = seen.length;
  const { exitCode, error } = await cliAt(`${server.url.href}/`, "get", "steps/daily");

  expect(exitCode).toBe(2);
  expect(error).toMatchObject({ error: { message: expect.stringContaining("AQT_HEALTH_URL") } });
  expect(seen.length).toBe(requestsBefore);
});

test("a missing API key is a usage error", async () => {
  let stderr = "";
  const exitCode = await run(["get", "steps/daily"], {}, { out: () => {}, err: (text) => (stderr += text) });

  expect(exitCode).toBe(2);
  expect(stderr).toContain("AQT_HEALTH_API_KEY");
});
