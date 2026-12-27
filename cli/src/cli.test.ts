import { afterAll, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { type Io, run } from "./cli";
import { savedPath } from "./config";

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
      case "/keys":
        if (request.method === "POST") return Response.json({ id: 7, key: "aqt_ingest_secret" });
        return Response.json({
          items: [
            { id: 1, name: "phone", role: "ingest" },
            { id: 7, name: "phone-2", role: "ingest", lastUsedAt: "2026-12-01T10:00:00Z" },
          ].slice(0, JSON.stringify(seen).includes("phone-2") ? 2 : 1),
        });
      case "/workouts":
        return Response.json({
          items: [{ id: "a", title: "Push \x1b]52;c;cm0=\x07day", start: "2026-12-01T10:00:00Z", end: "2026-12-01T11:00:00Z" }],
        });
      case "/records":
        return Response.json({ added: 2, removed: 0, rejected: [] });
      case "/moved":
        return Response.redirect("/target", 302);
      case "/gateway":
        return Response.json({ message: "Service unavailable" }, { status: 503, headers: { "x-request-id": "req-gateway" } });
      case "/validation":
        return Response.json(
          { error: { code: "invalid_request", message: "The request is invalid", requestId: "req-validation", details: [{ field: "first", code: "invalid_format", message: "must be a date" }] } },
          { status: 400, headers: { "x-request-id": "req-validation" } },
        );
      case "/validation-header":
        return Response.json(
          { error: { code: "invalid_request", message: "The request is invalid", details: [{ field: "first", code: "invalid_format", message: "must be a date" }] } },
          { status: 400, headers: { "x-request-id": "req-validation-header" } },
        );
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
const configHome = mkdtempSync(join(tmpdir(), "aqt-health-"));
afterAll(() => {
  rmSync(configHome, { recursive: true });
  return server.stop();
});

function recording(io: Partial<Io> = {}) {
  const output = { stdout: "", stderr: "" };
  const recorder: Io = {
    out: (text) => (output.stdout += text),
    err: (text) => (output.stderr += text),
    isTerminal: false,
    readSecret: () => Promise.reject(new Error("no question was expected")),
    ...io,
  };
  return { io: recorder, output };
}

async function cliAt(baseUrl: string, ...argv: string[]) {
  const { io, output } = recording();
  const exitCode = await run(argv, { AQT_HEALTH_URL: baseUrl, AQT_HEALTH_API_KEY: API_KEY }, io);
  const parse = (text: string): unknown => (text ? JSON.parse(text) : undefined);
  return { exitCode, json: parse(output.stdout), error: parse(output.stderr) };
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

  test("key and source settings are validated before a request", async () => {
    const before = seen.length;
    for (const argv of [
      ["create-key", "agent"],
      ["create-key", "agent", "role=bad"],
      ["create-key", "bad name", "role=reader"],
      ["create-key", "agent", "role=reader", "extra=x"],
      ["configure", "1", "cadenceMinutes=14"],
      ["configure", "1", "cadenceMinutes=1.5"],
      ["configure", "1", "lookbackDays=91"],
      ["connect", "google_health", "unexpected=x"],
    ]) {
      expect((await cli(...argv)).exitCode).toBe(2);
    }
    expect(seen.length).toBe(before);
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

describe("login", () => {
  const env = { XDG_CONFIG_HOME: join(configHome, "login") };

  test("a key is saved for its server only after the server took it", async () => {
    const wrong = recording({ readSecret: () => Promise.resolve("wrong-key") });
    expect(await run(["login", server.url.href], env, wrong.io)).toBe(1);
    expect(await Bun.file(savedPath(env)).exists()).toBe(false);

    const right = recording({ readSecret: () => Promise.resolve(`${API_KEY}\n`) });
    expect(await run(["login", server.url.href], env, right.io)).toBe(0);
    expect(right.output.stdout).not.toContain(API_KEY);
    expect(statSync(savedPath(env)).mode & 0o777).toBe(0o600);
    expect(await run(["days"], env, recording().io)).toBe(0);
  });

  test("a saved login and the environment never mix a key with another server", async () => {
    const before = seen.length;
    // Without a URL, a key of the environment is for localhost.
    expect(await run(["days"], { ...env, AQT_HEALTH_API_KEY: "other-key" }, recording().io)).toBe(1);
    const other = recording();
    expect(await run(["days"], { ...env, AQT_HEALTH_URL: new URL("other/", server.url).href }, other.io)).toBe(2);
    expect(seen.length).toBe(before);
  }, 10_000);
});

describe("in a terminal", () => {
  const env = { AQT_HEALTH_URL: server.url.href, AQT_HEALTH_API_KEY: API_KEY };

  test("connect shows a code for a new phone key and waits until the phone uses it", async () => {
    const { io, output } = recording({ isTerminal: true });
    expect(await run(["connect", "url=https://health.example.org/base"], env, io)).toBe(0);
    expect(seen.findLast(({ method }) => method === "POST")).toMatchObject({ path: "/keys", body: { name: "phone-2", role: "ingest" } });
    expect(output.stderr).toContain("▀");
    expect(output.stdout).toContain("Connected as phone-2");
  });

  test("connect makes no key when the phone could not use it", async () => {
    const before = seen.length;
    expect(await run(["connect"], env, recording({ isTerminal: true }).io)).toBe(2);
    expect(await run(["connect", "url=https://health.example.org"], env, recording().io)).toBe(2);
    expect(seen.length).toBe(before);
  });

  test("text of a provider cannot send commands to the terminal", async () => {
    const { io, output } = recording({ isTerminal: true });
    expect(await run(["workouts"], env, io)).toBe(0);
    expect(output.stdout).toMatch(/Push .*day/);
    expect(output.stdout).not.toContain("\x1b]");
  });

  test("an answer without a view, or of another form, stays JSON", async () => {
    const { io, output } = recording({ isTerminal: true });
    expect(await run(["day"], env, io)).toBe(0);
    expect(JSON.parse(output.stdout)).toEqual({ items: [] });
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
    expect(error).toEqual({ error: { code: "http_503", message: '{"message":"Service unavailable"}', status: 503, requestId: "req-gateway" } });
  });

  test("an API error keeps its machine-readable fields", async () => {
    expect((await cli("get", "validation")).error).toEqual({
      error: {
        code: "invalid_request",
        message: "The request is invalid",
        requestId: "req-validation",
        status: 400,
        details: [{ field: "first", code: "invalid_format", message: "must be a date" }],
      },
    });
    expect((await cli("get", "validation-header")).error).toEqual({
      error: {
        code: "invalid_request",
        message: "The request is invalid",
        requestId: "req-validation-header",
        status: 400,
        details: [{ field: "first", code: "invalid_format", message: "must be a date" }],
      },
    });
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

  test("a connection dropped before a write response is not retried", async () => {
    let connections = 0;
    const dropping = Bun.listen({
      hostname: "127.0.0.1",
      port: 0,
      socket: {
        open: () => void connections++,
        data(socket) {
          socket.end();
        },
      },
    });
    const { exitCode, error } = await cliAt(`http://127.0.0.1:${dropping.port}`, "create-key", "agent", "role=reader");
    dropping.stop(true);
    expect(exitCode).toBe(1);
    expect(error).toMatchObject({ error: { code: "network_error" } });
    expect(connections).toBe(1);
  }, 10_000);

  test("an OAuth callback is not retried after a dropped response", async () => {
    let connections = 0;
    const dropping = Bun.listen({
      hostname: "127.0.0.1",
      port: 0,
      socket: {
        open: () => void connections++,
        data(socket) {
          socket.end();
        },
      },
    });
    const { exitCode, error } = await cliAt(`http://127.0.0.1:${dropping.port}`, "get", "connections/google_health/callback");
    dropping.stop(true);
    expect(exitCode).toBe(1);
    expect(error).toMatchObject({ error: { code: "network_error" } });
    expect(connections).toBe(1);
  }, 10_000);

  test("a URL that is not http or a missing key is a usage error", async () => {
    const wrongUrl = recording();
    expect(await run(["days"], { AQT_HEALTH_URL: "localhost:8080", AQT_HEALTH_API_KEY: API_KEY }, wrongUrl.io)).toBe(2);
    expect(wrongUrl.output.stderr).toContain("AQT_HEALTH_URL");
    const noKey = recording();
    expect(await run(["days"], { XDG_CONFIG_HOME: configHome }, noKey.io)).toBe(2);
    expect(noKey.output.stderr).toContain("aqt-health login");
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
