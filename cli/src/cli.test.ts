import { Database } from "bun:sqlite";
import { afterAll, describe, expect, test } from "bun:test";
import { zipSync } from "fflate";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { run } from "./cli";
import { healthConnectBatches } from "./health-connect";

const API_KEY = "test-key";
type Seen = { method: string; path: string; body: unknown };
const seen: Seen[] = [];

const server = Bun.serve({
  port: 0,
  async fetch(request) {
    const url = new URL(request.url);
    const body = request.body ? ((await request.json()) as unknown) : undefined;
    seen.push({ method: request.method, path: url.pathname + url.search, body });
    if (request.headers.get("authorization") !== `Bearer ${API_KEY}`) {
      return Response.json({ error: { code: "unauthorized", message: "missing API key" } }, { status: 401 });
    }
    switch (url.pathname) {
      case "/sources":
        return Response.json({
          items: [
            { id: 1, provider: "hevy", account: "me" },
            { id: 2, provider: "withings", account: "7" },
            { id: 3, provider: "withings", account: "8" },
          ],
        });
      case "/metrics/weight/values": {
        const offset = Number(url.searchParams.get("offset") ?? 0);
        return Response.json({ items: [{ value: offset }, { value: offset + 1 }], ...(offset < 2 && { next: offset + 2 }) });
      }
      case "/metrics/looping/values":
        return Response.json({ items: [{ value: 1 }], next: 0 });
      case "/records":
        return Response.json({ added: 2, removed: 0, rejected: [] });
      case "/moved":
        return Response.redirect("/target", 302);
      case "/gateway":
        return Response.json({ message: "Service unavailable" }, { status: 503 });
      case "/openapi":
        return Response.json({
          paths: {
            "/days": { get: { summary: "The main numbers of each day", parameters: [{ name: "first", in: "query" }] } },
            "/metrics/{metric}": { get: { summary: "A metric over time", parameters: [{ name: "metric", in: "path", required: true }] } },
            "/records": { post: { summary: "Send records" } },
          },
        });
      default:
        if (request.method === "DELETE" || request.method === "PATCH") return new Response(null, { status: 204 });
        return Response.json({ items: [] });
    }
  },
});
afterAll(() => server.stop());

async function cliAt(baseUrl: string, ...argv: string[]) {
  let stdout = "";
  let stderr = "";
  const env = { AQT_HEALTH_URL: baseUrl, AQT_HEALTH_API_KEY: API_KEY };
  const exitCode = await run(argv, env, { out: (text) => (stdout += text), err: (text) => (stderr += text) });
  const parse = (text: string): unknown => (text ? JSON.parse(text) : undefined);
  return { exitCode, json: parse(stdout), error: parse(stderr) };
}
const cli = (...argv: string[]) => cliAt(server.url.href, ...argv);

/** The last request a command sends. */
async function requestOf(...argv: string[]) {
  expect((await cli(...argv)).exitCode).toBe(0);
  return seen.at(-1);
}

describe("commands", () => {
  test.each([
    [["brief", "2026-03-29"], "/brief?date=2026-03-29"],
    [["day", "2026-03-29", "timezone=Europe/Vienna"], "/days/2026-03-29?timezone=Europe%2FVienna"],
    [["day"], "/days/today"],
    [["days", "first=2026-03-01"], "/days?first=2026-03-01"],
    [["metric", "steps", "resolution=week"], "/metrics/steps?resolution=week"],
    [["values", "weight", "sourceId=2"], "/metrics/weight/values?sourceId=2"],
    [["exercises", "Bench Press"], "/exercises/Bench%20Press"],
    [["documents"], "/documents/kinds"],
    [["documents", "electrocardiogram", "limit=3"], "/documents?kind=electrocardiogram&limit=3"],
    [["syncs", "12"], "/syncs/12"],
    [["get", "/metrics/weight", "first=2026-01-01"], "/metrics/weight?first=2026-01-01"],
  ])("%p reads %s", async (argv, path) => {
    expect(await requestOf(...argv)).toEqual({ method: "GET", path, body: undefined });
  });

  test("a source is found by its ID or by the name of its provider", async () => {
    expect(await requestOf("sync", "hevy", "first=2020-01-01")).toEqual({
      method: "POST", path: "/syncs", body: { sourceId: 1, first: "2020-01-01" },
    });
    expect(await requestOf("sync", "3", "streams=sleep,activity")).toMatchObject({ body: { sourceId: 3, streams: ["sleep", "activity"] } });
    expect(await requestOf("sync")).toMatchObject({ path: "/syncs", body: {} });
    expect((await cli("sync", "withings")).error).toMatchObject({ error: { message: expect.stringContaining("2 (7), 3 (8)") } });
    expect((await cli("disconnect", "fitbit")).exitCode).toBe(2);
  });

  test("configure sends typed settings", async () => {
    expect(await requestOf("configure", "1", "syncEnabled=false", "cadenceMinutes=60", "disable=workouts")).toEqual({
      method: "PATCH", path: "/sources/1", body: { syncEnabled: false, cadenceMinutes: 60, streams: { workouts: false } },
    });
    expect((await cli("configure", "1", "syncEnabled=1")).exitCode).toBe(2);
    expect((await cli("configure", "1", "cadence=5")).exitCode).toBe(2);
  });

  test("keys are created with a role and revoked by ID", async () => {
    expect(await requestOf("create-key", "agent", "role=reader")).toMatchObject({ path: "/keys", body: { name: "agent", role: "reader" } });
    expect(await requestOf("revoke-key", "4")).toMatchObject({ method: "DELETE", path: "/keys/4" });
  });

  test("wrong usage names the right one and sends nothing", async () => {
    const before = seen.length;
    for (const argv of [["metric"], ["nonsense"], ["constructor"], ["days", "2026-01-01"], ["days", "first=1", "first=2"], ["days", "--first", "1"], ["days", "--apply"]]) {
      expect((await cli(...argv)).exitCode).toBe(2);
    }
    expect((await cli("metric")).error).toMatchObject({ error: { message: expect.stringContaining("aqt-health metric <metric>") } });
    expect(seen.length).toBe(before);
  });
});

describe("lists", () => {
  test("--all reads every page", async () => {
    expect((await cli("values", "weight", "--all")).json).toEqual({ items: [{ value: 0 }, { value: 1 }, { value: 2 }, { value: 3 }] });
  });

  test("--all stops at --max-items and tells where to continue", async () => {
    expect((await cli("values", "weight", "--all", "--max-items", "2")).json).toMatchObject({ next: 2 });
  });

  test("--all fails instead of reading the same page forever", async () => {
    expect((await cli("values", "looping", "--all")).error).toMatchObject({ error: { code: "invalid_response" } });
  });
});

describe("requests", () => {
  test("a redirect is reported, not followed with the API key", async () => {
    expect((await cli("get", "moved")).error).toMatchObject({ error: { code: "redirect", message: expect.stringContaining("/target") } });
    expect(seen.at(-1)?.path).toBe("/moved");
  });

  test("an error without the API's envelope is wrapped in one", async () => {
    const { exitCode, error } = await cli("get", "gateway");
    expect(exitCode).toBe(1);
    expect(error).toEqual({ error: { code: "http_503", message: '{"message":"Service unavailable"}' } });
  });

  test("a path cannot leave the base URL", async () => {
    const before = seen.length;
    expect((await cliAt(new URL("health/", server.url).href, "get", "..\\..\\admin")).exitCode).toBe(2);
    expect((await cliAt(`${server.url.href}/`, "days")).exitCode).toBe(2);
    expect(seen.length).toBe(before);
  });

  test("a connection dropped before any response is retried twice", async () => {
    let connections = 0;
    const dropping = Bun.listen({
      hostname: "127.0.0.1",
      port: 0,
      socket: {
        open: () => void connections++,
        data(socket) {
          if (connections > 2) socket.write('HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 12\r\n\r\n{"items":[]}');
          socket.end();
        },
      },
    });
    const { json } = await cliAt(`http://127.0.0.1:${dropping.port}`, "days");
    dropping.stop(true);
    expect(json).toEqual({ items: [] });
    expect(connections).toBe(3);
  }, 10_000);

  test("a URL that is not http or a missing key is a usage error", async () => {
    const messages: string[] = [];
    const io = { out: () => {}, err: (text: string) => void messages.push(text) };
    expect(await run(["days"], { AQT_HEALTH_URL: "localhost:8080", AQT_HEALTH_API_KEY: API_KEY }, io)).toBe(2);
    expect(await run(["days"], {}, io)).toBe(2);
    expect(messages[0]).toContain("AQT_HEALTH_URL");
    expect(messages[1]).toContain("AQT_HEALTH_API_KEY");
  });
});

test("endpoints lists reads and describes the one that a path means", async () => {
  expect((await cli("endpoints")).json).toEqual({
    endpoints: [
      { path: "/days", summary: "The main numbers of each day", parameters: ["first"] },
      { path: "/metrics/{metric}", summary: "A metric over time", parameters: ["metric"] },
    ],
  });
  expect((await cli("endpoints", "metrics/weight")).json).toMatchObject({ path: "/metrics/{metric}" });
  expect((await cli("endpoints", "records")).exitCode).toBe(2);
});

test("a Health Connect backup becomes facts with keys that stay the same", async () => {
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
      CREATE TABLE heart_rate_record_table (row_id INTEGER PRIMARY KEY, uuid BLOB, start_time INTEGER, end_time INTEGER);
      INSERT INTO heart_rate_record_table VALUES (1, X'cc', 1000, 5000);
      CREATE TABLE heart_rate_record_series_table (parent_key INTEGER REFERENCES heart_rate_record_table(row_id),
        beats_per_minute INTEGER, epoch_millis INTEGER);
      INSERT INTO heart_rate_record_series_table VALUES (1, 61, 1000), (1, 63, 4000), (1, 254, 4500);
      CREATE TABLE menstruation_flow_record_table (row_id INTEGER PRIMARY KEY, uuid BLOB, time INTEGER, flow INTEGER);
      INSERT INTO menstruation_flow_record_table VALUES (1, X'dd', 1000, 2);
      CREATE TABLE steps_record_table (row_id INTEGER PRIMARY KEY, uuid BLOB, start_time INTEGER, end_time INTEGER, count INTEGER);
      INSERT INTO steps_record_table VALUES (1, X'aabb', 1000, 90000, 0), (2, X'aacc', 1000, 90000, 12);
      CREATE TABLE weight_record_table (row_id INTEGER PRIMARY KEY, uuid BLOB, time INTEGER, weight REAL);
      INSERT INTO weight_record_table VALUES (1, X'1234', 1000, 74500);
    `);
    db.close();
    const zip = join(dir, "backup.zip");
    await Bun.write(zip, zipSync({ "health_connect_export.db": await Bun.file(file).bytes() }));
    await expect(healthConnectBatches(zip, 1024).next()).rejects.toThrow("exceeds the ZIP import limit");

    const before = seen.length;
    const counts = { "exercise-session": 1, "heart-rate": 1, "menstruation-flow": 1, steps: 2, weight: 1 };
    expect((await cli("import-health-connect", zip)).json).toEqual({ preview: true, counts });
    expect(seen.length).toBe(before);
    expect((await cli("import-health-connect", zip, "--apply")).json).toEqual({ counts, added: 10, removed: 0, rejected: [] });
    const pushes = seen.slice(before).map(({ body }) => body as { account: string; records: { key: string; facts: object[] }[] });
    expect(pushes[0]).toMatchObject({
      source: "health_connect",
      account: "example.app",
      records: [{
        key: "exercise-session:0afe",
        facts: [{ type: "workout", data: { title: "Legs", exercises: [{ title: "Squat", sets: [{ reps: 10 }] }] } }],
      }],
    });
    const at = (second: number) => `1970-01-01T00:00:0${second}.000Z`;
    expect(pushes.slice(1).flatMap(({ records }) => records)).toEqual([
      { key: "heart-rate:cc", facts: [
        { type: "sample", metric: "heart_rate", at: at(1), value: 61 },
        { type: "sample", metric: "heart_rate", at: at(4), value: 63 },
      ] },
      { key: "menstruation-flow:dd", facts: [
        { type: "document", kind: "menstruation-flow", start: at(1), data: expect.objectContaining({ flow: 2 }) },
      ] },
      { key: "steps:aabb", facts: [] },
      { key: "steps:aacc", facts: [{ type: "interval", metric: "steps", start: at(1), end: "1970-01-01T00:01:30.000Z", value: 12 }] },
      { key: "weight:1234", facts: [{ type: "sample", metric: "weight", at: at(1), value: 74.5 }] },
    ]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
