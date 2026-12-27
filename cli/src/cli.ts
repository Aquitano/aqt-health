import { type ParseArgsOptionsConfig, parseArgs } from "node:util";
import { type } from "arktype";
import { type Env, readSaved, save, savedPath } from "./config";
import { pairingCode, qrCode } from "./pairing";
import * as show from "./show";

export type Io = {
  out: (text: string) => void;
  err: (text: string) => void;
  /** Whether a person reads the output. Everything else gets JSON. */
  isTerminal: boolean;
  /** Asks for a secret without showing it, or reads it from a pipe. */
  readSecret: (question: string) => Promise<string>;
};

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
type Flags = { all: boolean; maxItems: number };
type Method = "GET" | "POST" | "PATCH" | "DELETE";
type Fields = Readonly<Record<string, string>>;
type Call = { config: Config; argument: string | undefined; fields: Fields; flags: Flags; io: Io };

type Command = {
  /** What follows the name, for example `<id>` or `[date]`. The brackets decide whether an argument is needed. */
  usage: string;
  about: string;
  /** Only `login` has none, because it comes before there is a configuration. */
  run?: (call: Call) => Promise<Result<unknown>>;
  /** How a terminal shows the result. Without it, or when the answer looks different, that is indented JSON. */
  show?: show.Show;
};

/** Reads one path. An argument becomes the last part of it, or the parameter `argumentAs`. */
function reads(usage: string, about: string, path: string, options: { argumentAs?: string; show?: show.Show } = {}): Command {
  const { argumentAs, ...shown } = options;
  return {
    usage,
    about,
    ...shown,
    run: ({ config, argument, fields, flags }) =>
      argument === undefined || !argumentAs
        ? read(config, argument === undefined ? path : `${path}/${encodeURIComponent(argument)}`, fields, flags)
        : read(config, path, { [argumentAs]: argument, ...fields }, flags),
  };
}

const groups: Record<string, Record<string, Command>> = {
  "Get started": {
    login: {
      usage: "<url>",
      about: "Ask for a key of the server and remember both",
      show: show.login,
    },
  },
  "Read health data": {
    brief: reads("[date]", "Last night and yesterday next to what is usual", "brief", { argumentAs: "date", show: show.brief }),
    day: {
      usage: "[date]",
      about: "Everything of one day (default today)",
      show: show.day,
      run: ({ config, argument, fields, flags }) => read(config, `days/${encodeURIComponent(argument ?? "today")}`, fields, flags),
    },
    days: reads("[first=] [last=]", "The main numbers of each day", "days", { show: show.days }),
    metrics: reads("", "Every metric and what is stored of it", "metrics", { show: show.metrics }),
    metric: reads("<metric> [first=] [last=] [resolution=day]", "A metric per 15m, hour, day, week or month", "metrics", { show: show.metric }),
    values: {
      usage: "<metric> [first=] [last=] [sourceId=]",
      about: "The values of a metric as its sources sent them",
      run: ({ config, argument = "", fields, flags }) =>
        read(config, `metrics/${encodeURIComponent(argument)}/values`, fields, flags),
    },
    sleep: reads("[first=] [last=] [stages=true]", "Nights and naps", "sleep", { show: show.sleep }),
    workouts: reads("[id] [first=] [last=]", "Workouts, or one with everything about it", "workouts", { show: show.workouts }),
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
    sources: reads("", "Every source with the state of its streams", "sources", { show: show.sources }),
    providers: reads("", "The services the server can fetch from", "providers"),
    connect: {
      usage: "[provider] [name=phone] [url=]",
      about: "Pair a phone with a QR code, or get the page that connects an account of a provider",
      show: show.connect,
      run: (call) => (call.argument === undefined ? pairPhone(call) : connectProvider(call)),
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
  },
  "Manage API keys": {
    keys: reads("", "Every key, without the keys themselves", "keys", { show: show.keys }),
    "create-key": {
      usage: "<name> role=<reader|ingest|owner>",
      about: "Create a key, which is shown once",
      run: ({ config, argument, fields }) => {
        const key = newKey(argument, fields);
        return key.ok ? send(config, "POST", "keys", key.value) : Promise.resolve(key);
      },
    },
    "revoke-key": {
      usage: "<id>",
      about: "Stop a key from working",
      run: ({ config, argument = "" }) => send(config, "DELETE", `keys/${encodeURIComponent(argument)}`),
    },
  },
};
const commands: Readonly<Record<string, Command>> = Object.assign({}, ...Object.values(groups));

const HELP = `aqt-health reads health data and manages syncs. A terminal shows text, and everything else gets JSON.

${Object.entries(groups)
  .map(([title, group]) => {
    const lines = Object.entries(group).map(([name, { usage, about }]) => `  aqt-health ${name} ${usage}`.trimEnd() + `\n      ${about}`);
    return `${title}\n${lines.join("\n")}`;
  })
  .join("\n\n")}

A source is its ID or the name of its provider, such as withings. Days are YYYY-MM-DD and include the last one.
Reads that depend on where days start take timezone=Europe/Vienna. The server has a default.

Options
  --json             Print JSON in a terminal too
  --pretty           Print indented JSON
  --all              Read every page of a list
  --max-items <n>    With --all, stop after a page brings the count to at least n
                     (default ${DEFAULT_MAX_ITEMS}). Continue with offset= and the returned next.

Environment, which counts more than what login saved
  AQT_HEALTH_URL      Where the server is (default ${DEFAULT_URL})
  AQT_HEALTH_API_KEY  A key of the server

Errors go to stderr. Exit code 1 means a failed request, 2 means a usage error.
`;

const options = {
  all: { type: "boolean", default: false },
  "max-items": { type: "string" },
  json: { type: "boolean", default: false },
  pretty: { type: "boolean", default: false },
  help: { type: "boolean", short: "h", default: false },
} as const satisfies ParseArgsOptionsConfig;

type Output = "text" | "json" | "indented";
type Parsed = { command: Command; argument: string | undefined; fields: Fields; flags: Flags; output: Output };

function parseCommand(argv: string[], isTerminal: boolean): Result<Parsed | "help"> {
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
  if (values["max-items"] !== undefined && !values.all) return usageError("--max-items only applies with --all");
  const maxItems = Number(values["max-items"] ?? DEFAULT_MAX_ITEMS);
  if (!Number.isSafeInteger(maxItems) || maxItems < 1) return usageError("--max-items must be a positive whole number");
  const output = values.pretty ? "indented" : isTerminal && !values.json ? "text" : "json";
  return ok({ command, argument, fields, flags: { all: values.all, maxItems }, output });
}

function serverUrl(url: string, name: string): Result<URL> {
  const baseUrl = URL.canParse(url) ? new URL(url) : undefined;
  if (baseUrl === undefined || !["http:", "https:"].includes(baseUrl.protocol)) {
    return usageError(`${name} must be an http or https URL`);
  }
  const plain =
    !baseUrl.pathname.includes("//") && !baseUrl.username && !baseUrl.password && !baseUrl.search && !baseUrl.hash;
  return plain ? ok(baseUrl) : usageError(`${name} must not hold credentials, a query, a fragment or an empty path segment`);
}

const configOf = (baseUrl: URL, apiKey: string): Config => ({ baseUrl, basePath: baseUrl.pathname.replace(/\/$/, ""), apiKey });

async function readConfig(env: Env): Promise<Result<Config>> {
  // A key of the environment never goes to the saved server, and a saved key only to the server it was saved for.
  const saved = env.AQT_HEALTH_API_KEY ? undefined : await readSaved(env);
  const baseUrl = serverUrl(env.AQT_HEALTH_URL ?? saved?.url ?? DEFAULT_URL, "AQT_HEALTH_URL");
  if (!baseUrl.ok) return baseUrl;
  const apiKey = env.AQT_HEALTH_API_KEY || (saved?.url === baseUrl.value.href ? saved.apiKey : undefined);
  if (!apiKey) return usageError(`There is no key for ${baseUrl.value.href}. Run aqt-health login <url>, or set AQT_HEALTH_URL and AQT_HEALTH_API_KEY.`);
  return ok(configOf(baseUrl.value, apiKey));
}

/** Saves the server and a key once the server has taken the key. */
async function login(url: string, env: Env, io: Io): Promise<Result<unknown>> {
  const baseUrl = serverUrl(url, "The URL");
  if (!baseUrl.ok) return baseUrl;
  const apiKey = (await io.readSecret(`Key for ${baseUrl.value.href}: `)).trim();
  if (!apiKey) return usageError("No key was entered");
  const answer = await read(configOf(baseUrl.value, apiKey), "sources", {}, { all: false, maxItems: 1 });
  if (!answer.ok) return answer;
  await save(env, { url: baseUrl.value.href, apiKey });
  return ok({ url: baseUrl.value.href, saved: savedPath(env) });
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

const connectionCode = (error: unknown) =>
  error instanceof Error && "code" in error && typeof error.code === "string" ? error.code : undefined;

// A socket-activated server stops its proxy 0.2 to 1.5s after the app exits when idle (measured
// under load), and a request that lands in between is dropped. Two retries 2s apart cover a gap of
// up to 4s, and the first retry after the gap starts the app.
const RECONNECT_DELAY_MS = 2_000;
const RECONNECT_RETRIES = 2;

async function fetchReconnecting(
  url: URL,
  init: RequestInit,
  shouldRetry: (error: unknown) => boolean,
  retriesLeft = RECONNECT_RETRIES,
): Promise<Response> {
  try {
    return await fetch(url, init);
  } catch (error) {
    if (retriesLeft === 0 || !shouldRetry(error)) throw error;
    await Bun.sleep(RECONNECT_DELAY_MS);
    return fetchReconnecting(url, init, shouldRetry, retriesLeft - 1);
  }
}

async function requestJson(config: Config, url: URL, method: Method = "GET", body?: string): Promise<Result<unknown>> {
  const networkError = (error: unknown) =>
    requestError("network_error", `Could not reach ${url.pathname} on ${url.origin}: ${String(error)}`);
  let response: Response;
  try {
    const shouldRetry = (error: unknown) => {
      const code = connectionCode(error);
      return code === "ECONNREFUSED" || (method === "GET" && !url.pathname.endsWith("/callback") && code === "ECONNRESET");
    };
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
    }, shouldRetry);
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
    const requestId = response.headers.get("x-request-id") ?? undefined;
    const body = isApiError
      ? {
          ...apiError,
          error: {
            ...apiError.error,
            status: response.status,
            ...(apiError.error.requestId === undefined && requestId !== undefined && { requestId }),
          },
        }
      : {
          error: {
            code: `http_${response.status}`,
            message: text || response.statusText,
            status: response.status,
            ...(requestId !== undefined && { requestId }),
          },
        };
    return { ok: false, failure: { exitCode: 1, body } };
  }
  if (json === undefined) return requestError("invalid_response", `${url.pathname} did not return JSON`);
  return ok(json);
}

const ApiError = type({ error: { code: "string", message: "string", "requestId?": "string", "details?": "unknown" } });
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
  const response = await read(config, "sources", {}, { all: false, maxItems: 1 });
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

const Keys = type({ items: type({ id: "number", name: "string", "lastUsedAt?": "string" }).array() });
const IssuedKey = type({ id: "number", key: "string" });
const PAIRING_CHECKS = 150;
const PAIRING_CHECK_MS = 2_000;

/** Makes a key that can only send records, shows it to the phone as a QR code, and waits until the phone uses it. */
async function pairPhone({ config, fields: { name = "phone", url, ...unknown }, io }: Call): Promise<Result<unknown>> {
  const [field] = Object.keys(unknown);
  if (field) return usageError(`connect does not take ${field}`);
  if (!io.isTerminal) return usageError("connect shows a QR code, so it needs a terminal. create-key makes a key without one.");
  const address = serverUrl(url ?? config.baseUrl.href, "url");
  if (!address.ok) return address;
  if (address.value.protocol !== "https:") {
    return usageError(
      `The phone only sends over https, and ${address.value.origin} is not. ` +
        "Pass the address the phone reaches, such as url=https://health.tailnet.ts.net. tailscale serve status shows it.",
    );
  }
  const keys = async () => {
    const answer = await read(config, "keys", {}, { all: false, maxItems: 1 });
    if (!answer.ok) return answer;
    const known = Keys(answer.value);
    return known instanceof type.errors ? requestError("invalid_response", "The server did not return its keys") : ok(known.items);
  };

  const before = await keys();
  if (!before.ok) return before;
  const taken = new Set(before.value.map((key) => key.name));
  let free = name;
  for (let number = 2; taken.has(free); number++) free = `${name}-${number}`;
  const created = await send(config, "POST", "keys", { name: free, role: "ingest" });
  if (!created.ok) return created;
  const issued = IssuedKey(created.value);
  if (issued instanceof type.errors) return requestError("invalid_response", "The server did not return the key");

  // Not on stdout, which only gets the result.
  io.err(`${qrCode(pairingCode(address.value.href, issued.key))}

In the AQT Health Sync app, tap "Scan QR code". The app is at https://github.com/Aquitano/aqt-health/releases
The phone has to reach ${address.value.origin}, so turn Tailscale on if that is a tailnet address.
The code holds a key that can send records and read nothing. "aqt-health revoke-key ${issued.id}" stops it.

Waiting for the phone. Ctrl+C stops waiting, and the code still works.
`);
  for (let check = 0; check < PAIRING_CHECKS; check++) {
    await Bun.sleep(PAIRING_CHECK_MS);
    const now = await keys();
    // The phone may be done by the time the connection is back, so a failed check is no reason to stop.
    if (now.ok && now.value.some((key) => key.id === issued.id && key.lastUsedAt)) return ok({ connected: free });
  }
  return requestError("not_connected", `The phone has not used the key yet. The code still works, and aqt-health revoke-key ${issued.id} stops it.`);
}

const list = (text: string) => text.split(",").map((item) => item.trim()).filter(Boolean);

function sourceUpdate({ syncEnabled, cadenceMinutes, lookbackDays, enable, disable, ...unknown }: Fields): Result<object> {
  const [field] = Object.keys(unknown);
  if (field) return usageError(`configure does not take ${field}`);
  if (syncEnabled !== undefined && !["true", "false"].includes(syncEnabled)) return usageError("syncEnabled must be true or false");
  const cadence = integerInRange("cadenceMinutes", cadenceMinutes, 15, 10_080);
  if (!cadence.ok) return cadence;
  const lookback = integerInRange("lookbackDays", lookbackDays, 1, 90);
  if (!lookback.ok) return lookback;
  const streams = Object.fromEntries([
    ...list(enable ?? "").map((stream) => [stream, true] as const),
    ...list(disable ?? "").map((stream) => [stream, false] as const),
  ]);
  return ok({
    ...(syncEnabled !== undefined && { syncEnabled: syncEnabled === "true" }),
    ...(cadence.value !== undefined && { cadenceMinutes: cadence.value }),
    ...(lookback.value !== undefined && { lookbackDays: lookback.value }),
    streams,
  });
}

function integerInRange(name: string, value: string | undefined, min: number, max: number): Result<number | undefined> {
  if (value === undefined) return ok(undefined);
  if (!/^\d+$/.test(value)) return usageError(`${name} must be a whole number between ${min} and ${max}`);
  const number = Number(value);
  return Number.isSafeInteger(number) && number >= min && number <= max
    ? ok(number)
    : usageError(`${name} must be a whole number between ${min} and ${max}`);
}

function newKey(name: string | undefined, fields: Fields): Result<object> {
  const [field] = Object.keys(fields).filter((field) => field !== "role");
  if (field) return usageError(`create-key does not take ${field}`);
  if (name === undefined || !/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(name)) {
    return usageError("create-key name must be 1 to 64 letters, digits, dots, underscores or hyphens, starting with a letter or digit");
  }
  const role = fields.role;
  if (role === undefined || !["reader", "ingest", "owner"].includes(role)) {
    return usageError("create-key needs role=reader, role=ingest or role=owner");
  }
  return ok({ name, role });
}

function connectProvider({ config, argument, fields }: Call): Promise<Result<unknown>> {
  const [field] = Object.keys(fields);
  return field
    ? Promise.resolve(usageError(`connect ${argument ?? "provider"} does not take ${field}`))
    : send(config, "POST", `connections/${encodeURIComponent(argument ?? "")}`);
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

const indented = (value: unknown) => JSON.stringify(value, null, 2);

export async function run(argv: string[], env: Env, io: Io): Promise<number> {
  const report = (failure: Failure) => {
    const error = io.isTerminal && !argv.includes("--json") ? show.error(failure.body) : undefined;
    io.err(`${error ?? JSON.stringify(failure.body)}\n`);
    return failure.exitCode;
  };
  const parsed = parseCommand(argv, io.isTerminal);
  if (!parsed.ok) return report(parsed.failure);
  if (parsed.value === "help") {
    io.out(HELP);
    return 0;
  }
  const { command, argument, fields, flags, output } = parsed.value;
  let result: Result<unknown>;
  if (command.run) {
    const config = await readConfig(env);
    result = config.ok ? await command.run({ config: config.value, argument, fields, flags, io }) : config;
  } else {
    result = await login(argument ?? "", env, io);
  }
  if (!result.ok) return report(result.failure);
  const text = output === "text" ? (command.show?.(result.value) ?? indented(result.value)) : undefined;
  io.out(`${text ?? (output === "indented" ? indented(result.value) : JSON.stringify(result.value))}\n`);
  return 0;
}
