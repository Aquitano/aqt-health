import { type ParseArgsOptionsConfig, parseArgs } from "node:util";
import { type } from "arktype";
import { healthConnectBatches } from "./health-connect";

export type Io = { out: (text: string) => void; err: (text: string) => void };
export type Env = Readonly<Record<string, string | undefined>>;

const DEFAULT_URL = "http://localhost:8080";
const DEFAULT_MAX_ITEMS = 50_000;

type Failure = { exitCode: 1 | 2; body: unknown };
type Result<T> = { ok: true; value: T } | { ok: false; failure: Failure };

const ok = <T>(value: T): Result<T> => ({ ok: true, value });
const usageError = (message: string): Result<never> => ({
  ok: false,
  failure: { exitCode: 2, body: { error: { code: "usage", message } } },
});
const requestError = (code: string, message: string): Result<never> => ({
  ok: false,
  failure: { exitCode: 1, body: { error: { code, message } } },
});

type Config = { baseUrl: URL; basePath: string; apiKey: string };
type Flags = { all: boolean; maxItems: number; apply: boolean };
type Method = "GET" | "POST" | "PATCH" | "DELETE";
type Fields = Readonly<Record<string, string>>;
type Call = { config: Config; argument: string | undefined; fields: Fields; flags: Flags };

type Command = {
  /** What follows the name, for example `<id>` or `[date]`. The brackets decide whether an argument is needed. */
  usage: string;
  about: string;
  /** Works without a server. */
  isLocal?: (flags: Flags) => boolean;
  run: (call: Call) => Promise<Result<unknown>>;
};

/** Reads one path. An argument becomes the last part of it, or the parameter `argumentAs`. */
function reads(usage: string, about: string, path: string, argumentAs?: string): Command {
  return {
    usage,
    about,
    run: ({ config, argument, fields, flags }) =>
      argument === undefined || !argumentAs
        ? read(config, argument === undefined ? path : `${path}/${encodeURIComponent(argument)}`, fields, flags)
        : read(config, path, { [argumentAs]: argument, ...fields }, flags),
  };
}

const groups: Record<string, Record<string, Command>> = {
  "Read health data": {
    brief: reads("[date]", "Last night and yesterday next to what is usual", "brief", "date"),
    day: {
      usage: "[date]",
      about: "Everything of one day (default today)",
      run: ({ config, argument, fields, flags }) => read(config, `days/${encodeURIComponent(argument ?? "today")}`, fields, flags),
    },
    days: reads("[first=] [last=]", "The main numbers of each day", "days"),
    metrics: reads("", "Every metric and what is stored of it", "metrics"),
    metric: reads("<metric> [first=] [last=] [resolution=day]", "A metric per 15m, hour, day, week or month", "metrics"),
    values: {
      usage: "<metric> [first=] [last=] [sourceId=]",
      about: "The values of a metric as its sources sent them",
      run: ({ config, argument = "", fields, flags }) =>
        read(config, `metrics/${encodeURIComponent(argument)}/values`, fields, flags),
    },
    sleep: reads("[first=] [last=] [stages=true]", "Nights and naps", "sleep"),
    workouts: reads("[id] [first=] [last=]", "Workouts, or one with everything about it", "workouts"),
    exercises: reads("[key] [limit=]", "Logged exercises with their best sets, or one from workout to workout", "exercises"),
    documents: {
      usage: "[kind] [first=] [last=]",
      about: "The kinds of stored documents, or those of one kind",
      run: ({ config, argument, fields, flags }) =>
        argument ? read(config, "documents", { kind: argument, ...fields }, flags) : read(config, "documents/kinds", fields, flags),
    },
    endpoints: {
      usage: "[path]",
      about: "Every read endpoint, or the parameters of one",
      run: ({ config, argument }) => describeEndpoints(config, argument),
    },
    get: {
      usage: "<path> [name=value]...",
      about: "Read any path of the API, such as metrics/weight",
      run: ({ config, argument = "", fields, flags }) => read(config, argument, fields, flags),
    },
  },
  "Sync sources": {
    sources: reads("", "Every source with the state of its streams", "sources"),
    providers: reads("", "The services the server can fetch from", "providers"),
    connect: {
      usage: "<provider>",
      about: "Get the page that connects an account, new or again",
      run: ({ config, argument = "" }) => send(config, "POST", `connections/${encodeURIComponent(argument)}`),
    },
    disconnect: {
      usage: "<source>",
      about: "Forget the tokens of an account and keep its data",
      run: ({ config, argument }) => withSource(config, argument, (id) => send(config, "DELETE", `sources/${id}`)),
    },
    configure: {
      usage: "<source> [syncEnabled=] [cadenceMinutes=] [lookbackDays=] [enable=streams] [disable=streams]",
      about: "Change how a source syncs",
      run: ({ config, argument, fields }) => {
        const update = sourceUpdate(fields);
        return update.ok ? withSource(config, argument, (id) => send(config, "PATCH", `sources/${id}`, update.value)) : Promise.resolve(update);
      },
    },
    sync: {
      usage: "[source] [streams=a,b] [first=2020-01-01] [last=]",
      about: "Sync now, from where each stream is or from a day on",
      run: ({ config, argument, fields: { streams, ...days } }) => {
        const body = { ...days, ...(streams && { streams: list(streams) }) };
        return argument === undefined
          ? send(config, "POST", "syncs", body)
          : withSource(config, argument, (sourceId) => send(config, "POST", "syncs", { sourceId, ...body }));
      },
    },
    syncs: reads("[id] [limit=]", "The last syncs, or how one goes", "syncs"),
    "import-health-connect": {
      usage: "<backup.zip|export.db> [--apply]",
      about: "Count the records of an Android backup, or send them with --apply",
      isLocal: ({ apply }) => !apply,
      run: ({ config, argument = "", flags }) => importHealthConnect(argument, flags.apply ? config : undefined),
    },
  },
  "Manage API keys": {
    keys: reads("", "Every key, without the keys themselves", "keys"),
    "create-key": {
      usage: "<name> role=<reader|ingest|owner>",
      about: "Create a key, which is shown once",
      run: ({ config, argument, fields }) => send(config, "POST", "keys", { name: argument, ...fields }),
    },
    "revoke-key": {
      usage: "<id>",
      about: "Stop a key from working",
      run: ({ config, argument = "" }) => send(config, "DELETE", `keys/${encodeURIComponent(argument)}`),
    },
  },
};
const commands: Readonly<Record<string, Command>> = Object.assign({}, ...Object.values(groups));

const HELP = `aqt-health reads health data and manages syncs. Results are JSON.

${Object.entries(groups)
  .map(([title, group]) => {
    const lines = Object.entries(group).map(([name, { usage, about }]) => `  aqt-health ${name} ${usage}`.trimEnd() + `\n      ${about}`);
    return `${title}\n${lines.join("\n")}`;
  })
  .join("\n\n")}

A source is its ID or the name of its provider, such as withings. Days are YYYY-MM-DD and include the last one.
Reads that depend on where days start take timezone=Europe/Vienna. The server has a default.

Options
  --pretty           Indent the JSON
  --all              Read every page of a list
  --max-items <n>    With --all, stop after a page brings the count to at least n
                     (default ${DEFAULT_MAX_ITEMS}). Continue with offset= and the returned next.

Environment
  AQT_HEALTH_URL      Where the server is (default ${DEFAULT_URL})
  AQT_HEALTH_API_KEY  A key of the server

Errors are JSON on stderr. Exit code 1 means a failed request or import, 2 means a usage error.
`;

const options = {
  apply: { type: "boolean", default: false },
  all: { type: "boolean", default: false },
  "max-items": { type: "string" },
  pretty: { type: "boolean", default: false },
  help: { type: "boolean", short: "h", default: false },
} as const satisfies ParseArgsOptionsConfig;

type Parsed = { command: Command; argument: string | undefined; fields: Fields; flags: Flags; pretty: boolean };

function parseCommand(argv: string[]): Result<Parsed | "help"> {
  let parsed: ReturnType<typeof parseArgs<{ allowPositionals: true; options: typeof options }>>;
  try {
    parsed = parseArgs({ args: argv, allowPositionals: true, options });
  } catch (error) {
    const reason = error instanceof Error ? error.message.split(". ", 1)[0] : String(error);
    return usageError(`${reason}. Pass parameters as name=value, for example first=2026-11-01.`);
  }
  const { values, positionals } = parsed;
  const [name, ...rest] = positionals;
  if (values.help || name === undefined || name === "help") return ok("help");
  const command = Object.hasOwn(commands, name) ? commands[name] : undefined;
  if (!command) return usageError(`Unknown command "${name}". See aqt-health --help.`);
  const usage = `Use aqt-health ${name} ${command.usage}`.trimEnd();

  const takesArgument = /^[<[][^=]*[>\]]/.test(command.usage);
  const argument = takesArgument && rest[0] !== undefined && !/^\w+=/.test(rest[0]) ? rest.shift() : undefined;
  if (command.usage.startsWith("<") && !argument) return usageError(usage);
  const fields: Record<string, string> = {};
  for (const pair of rest) {
    const [, field, value] = /^(\w+)=(.*)$/s.exec(pair) ?? [];
    if (field === undefined || value === undefined) return usageError(`${usage}. "${pair}" is not name=value.`);
    if (Object.hasOwn(fields, field)) return usageError(`Pass ${field} once`);
    fields[field] = value;
  }
  if (values.apply && name !== "import-health-connect") return usageError("--apply only applies to import-health-connect");
  if (values["max-items"] !== undefined && !values.all) return usageError("--max-items only applies with --all");
  const maxItems = Number(values["max-items"] ?? DEFAULT_MAX_ITEMS);
  if (!Number.isSafeInteger(maxItems) || maxItems < 1) return usageError("--max-items must be a positive whole number");
  return ok({ command, argument, fields, flags: { all: values.all, maxItems, apply: values.apply }, pretty: values.pretty });
}

function readConfig(env: Env): Result<Config> {
  const apiKey = env.AQT_HEALTH_API_KEY;
  if (!apiKey) return usageError("Set AQT_HEALTH_API_KEY to an aqt-health API key");
  const url = env.AQT_HEALTH_URL ?? DEFAULT_URL;
  const baseUrl = URL.canParse(url) ? new URL(url) : undefined;
  if (baseUrl === undefined || !["http:", "https:"].includes(baseUrl.protocol)) {
    return usageError("AQT_HEALTH_URL must be an http or https URL");
  }
  const plain =
    !baseUrl.pathname.includes("//") && !baseUrl.username && !baseUrl.password && !baseUrl.search && !baseUrl.hash;
  if (!plain) {
    return usageError("AQT_HEALTH_URL must not hold credentials, a query, a fragment or an empty path segment");
  }
  return ok({ baseUrl, basePath: baseUrl.pathname.replace(/\/$/, ""), apiKey });
}

/** Checks the path the request will really use: the URL parser resolves .. and turns backslashes into slashes. */
function resolve(config: Config, path: string): Result<URL> {
  if (/[?#]/.test(path)) return usageError(`Pass parameters as name=value after the path, not inside "${path}"`);
  const url = new URL(config.baseUrl.origin);
  url.pathname = `${config.basePath}/${path.replace(/^[\\/]+/, "")}`;
  if (url.origin !== config.baseUrl.origin || !url.pathname.startsWith(`${config.basePath}/`)) {
    return usageError(`${path} is outside of ${config.baseUrl.href}`);
  }
  return ok(url);
}

function parseJson(text: string): unknown {
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return undefined;
  }
}

const isDroppedConnection = (error: unknown) =>
  error instanceof Error && "code" in error && (error.code === "ECONNRESET" || error.code === "ECONNREFUSED");

// A socket-activated server stops its proxy 0.2 to 1.5s after the app exits when idle (measured
// under load), and a request that lands in between is dropped. Two retries 2s apart cover a gap of
// up to 4s, and the first retry after the gap starts the app.
const RECONNECT_DELAY_MS = 2_000;
const RECONNECT_RETRIES = 2;

async function fetchReconnecting(url: URL, init: RequestInit, retriesLeft = RECONNECT_RETRIES): Promise<Response> {
  try {
    return await fetch(url, init);
  } catch (error) {
    if (retriesLeft === 0 || !isDroppedConnection(error)) throw error;
    await Bun.sleep(RECONNECT_DELAY_MS);
    return fetchReconnecting(url, init, retriesLeft - 1);
  }
}

async function requestJson(config: Config, url: URL, method: Method = "GET", body?: string): Promise<Result<unknown>> {
  const networkError = (error: unknown) =>
    requestError("network_error", `Could not reach ${url.pathname} on ${url.origin}: ${String(error)}`);
  let response: Response;
  try {
    response = await fetchReconnecting(url, {
      method,
      ...(body !== undefined && { body }),
      headers: {
        authorization: `Bearer ${config.apiKey}`,
        accept: "application/json",
        ...(body !== undefined && { "content-type": "application/json" }),
      },
      // A followed redirect could carry the API key somewhere else.
      redirect: "manual",
    });
  } catch (error) {
    return networkError(error);
  }
  if (response.status >= 300 && response.status < 400) {
    response.body?.cancel().catch(() => {});
    const location = response.headers.get("location") ?? "no Location";
    return requestError("redirect", `${url.pathname} redirected to ${location}, and the CLI does not follow redirects`);
  }
  let text: string;
  try {
    text = await response.text();
  } catch (error) {
    return networkError(error);
  }
  if (response.status === 204) return ok({ done: true });
  const json = parseJson(text);
  if (!response.ok) {
    const apiError = ApiError(json);
    const isApiError = !(apiError instanceof type.errors);
    const fallback = { error: { code: `http_${response.status}`, message: text || response.statusText } };
    return { ok: false, failure: { exitCode: 1, body: isApiError ? apiError : fallback } };
  }
  if (json === undefined) return requestError("invalid_response", `${url.pathname} did not return JSON`);
  return ok(json);
}

const ApiError = type({ error: { code: "string", message: "string" } });
const Page = type({ items: "unknown[]", "next?": "number" });

async function read(config: Config, path: string, fields: Fields, { all, maxItems }: Flags): Promise<Result<unknown>> {
  const target = resolve(config, path);
  if (!target.ok) return target;
  const url = target.value;
  for (const [name, value] of Object.entries(fields)) url.searchParams.set(name, value);
  if (!all) return requestJson(config, url);

  const items: unknown[] = [];
  for (;;) {
    const response = await requestJson(config, url);
    if (!response.ok) return response;
    const page = Page(response.value);
    if (page instanceof type.errors) {
      return requestError("not_a_list", `${url.pathname} does not return a list, so --all does not apply`);
    }
    items.push(...page.items);
    if (page.next === undefined || items.length >= maxItems) return ok({ ...page, items });
    if (page.next <= Number(url.searchParams.get("offset") ?? 0)) {
      return requestError("invalid_response", `${url.pathname} returned a next page that is not further on`);
    }
    url.searchParams.set("offset", String(page.next));
  }
}

async function send(config: Config, method: Method, path: string, body?: object): Promise<Result<unknown>> {
  const target = resolve(config, path);
  return target.ok ? requestJson(config, target.value, method, body && JSON.stringify(body)) : target;
}

const Sources = type({ items: type({ id: "number", provider: "string", account: "string" }).array() });

/** Finds the source that an ID or the name of a provider means. */
async function withSource(
  config: Config,
  name: string | undefined,
  use: (id: number) => Promise<Result<unknown>>,
): Promise<Result<unknown>> {
  if (name && /^\d+$/.test(name)) return use(Number(name));
  const response = await read(config, "sources", {}, { all: false, maxItems: 1, apply: false });
  if (!response.ok) return response;
  const sources = Sources(response.value);
  if (sources instanceof type.errors) return requestError("invalid_response", "The server did not return its sources");
  const [source, ...others] = sources.items.filter(({ provider }) => provider === name);
  if (!source) return usageError(`There is no source "${name}". See aqt-health sources.`);
  if (others.length) {
    const ids = [source, ...others].map(({ id, account }) => `${id} (${account})`).join(", ");
    return usageError(`${name} has several accounts. Use one of the IDs ${ids}.`);
  }
  return use(source.id);
}

const list = (text: string) => text.split(",").map((item) => item.trim()).filter(Boolean);

function sourceUpdate({ syncEnabled, cadenceMinutes, lookbackDays, enable, disable, ...unknown }: Fields): Result<object> {
  const [field] = Object.keys(unknown);
  if (field) return usageError(`configure does not take ${field}`);
  if (syncEnabled !== undefined && !["true", "false"].includes(syncEnabled)) return usageError("syncEnabled must be true or false");
  const streams = Object.fromEntries([
    ...list(enable ?? "").map((stream) => [stream, true] as const),
    ...list(disable ?? "").map((stream) => [stream, false] as const),
  ]);
  return ok({
    ...(syncEnabled !== undefined && { syncEnabled: syncEnabled === "true" }),
    ...(cadenceMinutes !== undefined && { cadenceMinutes: Number(cadenceMinutes) }),
    ...(lookbackDays !== undefined && { lookbackDays: Number(lookbackDays) }),
    streams,
  });
}

const Parameter = type({ name: "string", in: "string", "required?": "boolean", "description?": "string", "schema?": "object" });
const Operation = type({ "summary?": "string", "description?": "string", "parameters?": Parameter.array() });
const OpenApi = type({ paths: { "[string]": { "get?": Operation } } });

const templatePattern = (template: string) =>
  new RegExp(`^${template.split(/\{[^}]+\}/).map((literal) => literal.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("[^/]+")}$`);

async function describeEndpoints(config: Config, path: string | undefined): Promise<Result<unknown>> {
  const spec = await send(config, "GET", "openapi");
  if (!spec.ok) return spec;
  const document = OpenApi(spec.value);
  if (document instanceof type.errors) {
    return requestError("invalid_openapi", `The API's OpenAPI document is not readable: ${document.summary}`);
  }
  const endpoints = Object.entries(document.paths).flatMap(([template, { get }]) => (get ? [{ path: template, ...get }] : []));
  if (path === undefined) {
    return ok({
      endpoints: endpoints.map(({ path, summary, parameters = [] }) => ({
        path,
        summary,
        parameters: parameters.map(({ name }) => name),
      })),
    });
  }
  const wanted = `/${path.replace(/^\/+/, "")}`;
  const match =
    endpoints.find((endpoint) => endpoint.path === wanted) ??
    endpoints.find((endpoint) => templatePattern(endpoint.path).test(wanted));
  return match ? ok(match) : usageError(`No read endpoint matches ${wanted}. Run aqt-health endpoints to list them.`);
}

const Pushed = type({ added: "number", removed: "number", rejected: type({ "key?": "string", reason: "string" }).array() });

async function importHealthConnect(file: string, config?: Config): Promise<Result<unknown>> {
  const counts: Record<string, number> = {};
  const total = { added: 0, removed: 0, rejected: [] as unknown[] };
  try {
    for await (const { dataType, account, records } of healthConnectBatches(file)) {
      counts[dataType] = (counts[dataType] ?? 0) + records.length;
      if (!config) continue;
      const target = resolve(config, "records");
      if (!target.ok) return target;
      const body = `{"source":"health_connect","account":${JSON.stringify(account)},"records":[${records.join(",")}]}`;
      const response = await requestJson(config, target.value, "POST", body);
      if (!response.ok) return response;
      const pushed = Pushed(response.value);
      if (pushed instanceof type.errors) return requestError("invalid_response", "The server did not say what it stored");
      total.added += pushed.added;
      total.removed += pushed.removed;
      total.rejected.push(...pushed.rejected);
    }
    return ok(config ? { counts, ...total } : { preview: true, counts });
  } catch (error) {
    return requestError("import_failed", `Could not import Health Connect: ${String(error)}`);
  }
}

export async function run(argv: string[], env: Env, io: Io): Promise<number> {
  const report = (failure: Failure) => {
    io.err(`${JSON.stringify(failure.body)}\n`);
    return failure.exitCode;
  };
  const parsed = parseCommand(argv);
  if (!parsed.ok) return report(parsed.failure);
  if (parsed.value === "help") {
    io.out(HELP);
    return 0;
  }
  const { command, argument, fields, flags, pretty } = parsed.value;
  const config = readConfig(command.isLocal?.(flags) ? { ...env, AQT_HEALTH_API_KEY: "none" } : env);
  if (!config.ok) return report(config.failure);
  const result = await command.run({ config: config.value, argument, fields, flags });
  if (!result.ok) return report(result.failure);
  io.out(`${JSON.stringify(result.value, null, pretty ? 2 : undefined)}\n`);
  return 0;
}
