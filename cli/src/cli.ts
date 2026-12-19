import { type ParseArgsOptionsConfig, parseArgs } from "node:util";
import { type } from "arktype";
import { healthConnectBatches } from "./health-connect";

export type Io = { out: (text: string) => void; err: (text: string) => void };
export type Env = Readonly<Record<string, string | undefined>>;

const DEFAULT_URL = "http://localhost:8080";
const DEFAULT_MAX_ITEMS = 50_000;

const HELP = `aqt-health reads health data and manages syncs. Results are JSON.

Read data
  aqt-health day [YYYY-MM-DD] [modules=steps,sleep,workouts] [timezone=Europe/Berlin]
  aqt-health brief [YYYY-MM-DD]          Compare sleep and recovery with the prior week
  aqt-health workouts [exercise="bench press"] [latest=true] [provider=hevy]
  aqt-health lifts ["bench press"]        Summarize sets, reps, top weight and volume
  aqt-health progress ["bench press"]     Compare working sets from recent sessions
  aqt-health data-points [type]          List available data, or read one type
  aqt-health status [provider]           Check connections and granted data types
  aqt-health sync-job <provider> [id]    Check a job (default latest)
  aqt-health schedule <provider>         Read the account's sync schedule
  aqt-health endpoints [path]            List read endpoints or inspect parameters
  aqt-health get <path> [name=value]...  Read an API path such as metrics/heart_rate/daily

Manage read-only keys with an owner key
  aqt-health agent-key create <name>     Returns the secret once
  aqt-health agent-key list              Show active names and IDs
  aqt-health agent-key revoke <id>       Disable one key immediately

Sync data
  aqt-health connect <google-health|withings>  Get the consent URL for a connection
  aqt-health sync <provider> [dataTypes=...] [from=... to=...] [pageSize=...]
  aqt-health schedule <provider> enabled=true [cadenceMinutes=...] [lookbackDays=...] [dataTypes=...]
  aqt-health import-health-connect <backup.zip|export.db> [--apply]

Use hevy, google-health or withings. Sync starts a job and returns its ID.
Hevy reads all changes by default. Google and Withings read the past seven days.
Use ISO timestamps for from and to. Separate data types with commas.
Pass providerInstanceId=... to select an account. Set enabled=false to pause a schedule.
The Health Connect import previews counts locally. --apply uploads records to your server.

Options
  --pretty           Indent the JSON
  --all              Follow cursors on paged reads
  --max-items <n>    With --all, stop after a page brings the count to at least n
                     (default ${DEFAULT_MAX_ITEMS}). Continue with meta.nextCursor.

Environment
  AQT_HEALTH_URL        API base URL (default ${DEFAULT_URL})
  AQT_HEALTH_API_KEY    API key for the server
  AQT_HEALTH_TIMEZONE   Time zone for day and brief (default local)

Errors are JSON on stderr. Exit code 1 means a failed request or import, 2 means a usage error.
`;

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

type GetCommand = {
  kind: "get";
  path: string;
  params: ReadonlyArray<readonly [name: string, value: string]>;
  all: boolean;
  maxItems: number;
  pretty: boolean;
};
type Write =
  | { method: "PUT" | "POST"; body: string; idempotencyKey?: string }
  | { method: "DELETE"; body?: never; idempotencyKey?: never };
type Command =
  | { kind: "help" }
  | { kind: "endpoints"; path: string | undefined; pretty: boolean }
  | { kind: "connect"; provider: "google-health" | "withings"; pretty: boolean }
  | { kind: "schedule"; provider: string; instance: string | undefined; request: Write | undefined; pretty: boolean }
  | { kind: "write"; path: string; request: Write; pretty: boolean }
  | { kind: "import"; file: string; apply: boolean; pretty: boolean }
  | GetCommand;

const options = {
  apply: { type: "boolean", default: false },
  all: { type: "boolean", default: false },
  "max-items": { type: "string" },
  pretty: { type: "boolean", default: false },
  help: { type: "boolean", short: "h", default: false },
} as const satisfies ParseArgsOptionsConfig;

function parseFlags(argv: string[]) {
  try {
    return ok(parseArgs({ args: argv, allowPositionals: true, options }));
  } catch (error) {
    const reason = error instanceof Error ? error.message.split(". ", 1)[0] : String(error);
    return usageError(`${reason}. Pass query parameters as name=value, for example fromDate=2026-11-01.`);
  }
}

const identifier = /^[a-zA-Z0-9][a-zA-Z0-9_-]*$/;

function syncCommand(
  name: "sync" | "schedule",
  provider: string,
  params: Map<string, string>,
  pretty: boolean,
): Result<Command> {
  const instance = params.get("providerInstanceId");
  const scheduling = name === "schedule";
  if (scheduling) {
    if (instance !== undefined && !identifier.test(instance)) return usageError("Invalid providerInstanceId for schedule");
    params.delete("providerInstanceId");
  }
  const allowed = scheduling
    ? ["enabled", "dataTypes", "cadenceMinutes", "lookbackDays"]
    : ["providerInstanceId", "dataTypes", "from", "to", "pageSize"];
  const payload: Record<string, string | number | boolean | string[]> = {};
  for (const [key, value] of params) {
    if (!allowed.includes(key) || !value.trim()) return usageError(`Expected ${allowed.join(", ")} for ${name}, each with a value`);
    if (key === "dataTypes") {
      const types = value.split(",").map(t => t.trim());
      if (types.includes("")) return usageError("dataTypes needs a comma-separated list");
      payload[key] = types;
    } else if (key === "enabled") {
      if (value !== "true" && value !== "false") return usageError("enabled must be true or false");
      payload[key] = value === "true";
    } else if (["pageSize", "cadenceMinutes", "lookbackDays"].includes(key)) {
      if (!Number.isSafeInteger(Number(value)) || Number(value) < 1) return usageError(`${key} must be a positive whole number`);
      payload[key] = Number(value);
    } else {
      payload[key] = value;
    }
  }
  const body = JSON.stringify(payload);
  if (scheduling) {
    const request: Write | undefined = params.size ? { method: "PUT", body } : undefined;
    return ok({ kind: "schedule", provider, instance, request, pretty });
  }
  const request: Write = { method: "POST", body, idempotencyKey: crypto.randomUUID() };
  return ok({ kind: "write", request, path: `providers/${provider}/sync-jobs`, pretty });
}

function parseParams(pairs: string[]): Result<Array<readonly [string, string]>> {
  const params: Array<readonly [string, string]> = [];
  for (const pair of pairs) {
    const separator = pair.indexOf("=");
    if (separator <= 0) return usageError(`Expected a query parameter as name=value, got "${pair}"`);
    params.push([pair.slice(0, separator), pair.slice(separator + 1)]);
  }
  return ok(params);
}

function parseCommand(argv: string[], env: Env): Result<Command> {
  const flags = parseFlags(argv);
  if (!flags.ok) return flags;
  const { values, positionals } = flags.value;
  const [name, ...rest] = positionals;
  if (values.help || name === undefined || name === "help") return ok({ kind: "help" });

  if (name === "endpoints") {
    if (rest.length > 1 || values.apply || values.all || values["max-items"] !== undefined) {
      return usageError("endpoints takes at most one path, and no --all or --max-items");
    }
    return ok({ kind: "endpoints", path: rest[0], pretty: values.pretty });
  }
  const [arg, ...trailing] = rest;
  const { pretty, all, apply } = values;
  if (name === "import-health-connect") {
    if (!arg || trailing.length || all || values["max-items"] !== undefined) {
      return usageError("Use import-health-connect <backup.zip|export.db> [--apply]");
    }
    return ok({ kind: "import", file: arg, apply, pretty });
  }
  if (apply) return usageError("--apply only applies to import-health-connect");

  let path: string;
  let pairs = trailing;
  const defaults: Record<string, string> = {};
  switch (name) {
    case "agent-key": {
      const usage = "Use agent-key create <name>, agent-key list or agent-key revoke <id>";
      if (all || values["max-items"] !== undefined) return usageError(usage);
      path = "admin/agent-keys";
      if (arg === "list" && !trailing.length) break;
      const [value] = trailing;
      if (trailing.length !== 1 || !value) return usageError(usage);
      if (arg === "create") {
        return ok({ kind: "write", path, request: { method: "POST", body: JSON.stringify({ name: value }) }, pretty });
      }
      if (arg === "revoke" && /^[1-9]\d*$/.test(value)) {
        return ok({ kind: "write", path: `${path}/${value}`, request: { method: "DELETE" }, pretty });
      }
      return usageError(usage);
    }
    case "connect":
      if ((arg !== "google-health" && arg !== "withings") || trailing.length || all || values["max-items"] !== undefined) {
        return usageError("Use connect google-health or connect withings. Hevy uses AQT_HEALTH_HEVY_API_KEY on the server.");
      }
      return ok({ kind: "connect", provider: arg, pretty });
    case "get":
      if (!arg) return usageError("get needs a path, for example: aqt-health get steps/daily date=2026-11-01");
      path = arg;
      break;
    case "day":
    case "brief":
      path = `health/${name}`;
      if (name === "brief" && all) return usageError("brief returns one day and does not take --all");
      if (arg?.includes("=")) pairs = rest;
      defaults.date = arg && !arg.includes("=") ? arg : "today";
      defaults.timezone = env.AQT_HEALTH_TIMEZONE ?? Intl.DateTimeFormat().resolvedOptions().timeZone;
      if (name === "day") defaults.includeSource = "true";
      break;
    case "workouts":
      path = "workouts";
      pairs = rest;
      break;
    case "lifts":
    case "progress":
      if (name === "progress" && all) return usageError("progress summarizes recent sessions. Use limit=... or narrow the date range.");
      path = name === "progress" ? "workouts/progress" : "workouts/exercises";
      if (arg?.includes("=")) pairs = rest;
      else if (arg) defaults.exercise = arg;
      defaults.includeSource = "true";
      break;
    case "data-points":
      path = arg ? "data-points" : "data-points/catalog";
      if (arg?.includes("=")) pairs = rest;
      else if (arg) defaults.dataType = arg;
      break;
    case "status":
      if (trailing.length || (arg && !identifier.test(arg))) return usageError("Use status [provider]");
      path = arg ? `providers/${arg}/status` : "providers/status";
      break;
    case "sync-job":
      if (!arg || !identifier.test(arg) || trailing.length > 1 || !identifier.test(trailing[0] ?? "latest")) {
        return usageError("Use sync-job <provider> [jobId]");
      }
      path = `providers/${arg}/sync-jobs/${trailing[0] ?? "latest"}`;
      pairs = [];
      break;
    case "schedule":
    case "sync": {
      if (!arg || !identifier.test(arg) || all || values["max-items"] !== undefined) {
        return usageError(`Use ${name} <provider> [name=value]...`);
      }
      const params = parseParams(trailing);
      if (!params.ok) return params;
      const fields = new Map(params.value);
      if (fields.size !== trailing.length) return usageError("Pass each parameter once");
      return syncCommand(name, arg, fields, pretty);
    }
    default:
      return usageError(`Unknown command "${name}". See aqt-health --help.`);
  }
  const parsed = parseParams(pairs);
  if (!parsed.ok) return parsed;
  const params = parsed.value;

  const maxItemsText = values["max-items"];
  if (maxItemsText !== undefined && !values.all) return usageError("--max-items only applies with --all");
  const maxItems = maxItemsText === undefined ? DEFAULT_MAX_ITEMS : Number(maxItemsText);
  if (!Number.isSafeInteger(maxItems) || maxItems < 1) return usageError("--max-items must be a positive whole number");

  const fields = new Map(params);
  if (name === "workouts" || (name === "data-points" && arg)) {
    defaults.includeSource = "true";
    const latest = params.find(([key]) => key === "latest")?.[1];
    if (latest?.toLowerCase() !== "true") {
      defaults.order = "desc";
      if (!all) defaults.limit = "10";
    }
  }
  for (const [key, value] of Object.entries(defaults)) if (!fields.has(key)) params.push([key, value]);
  return ok({ kind: "get", path, params, all, maxItems, pretty });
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

/** Ktor decodes each path segment before it matches a route, so %6Fauth reaches the OAuth routes too. */
function isOAuthPath(path: string) {
  return path.split("/").some((segment) => {
    try {
      return decodeURIComponent(segment) === "oauth";
    } catch {
      return false;
    }
  });
}
function apiUrl(config: Config, pathname: string): Result<URL> {
  const url = new URL(config.baseUrl.origin);
  url.pathname = config.basePath + pathname;
  if (url.origin !== config.baseUrl.origin) return usageError(`Refusing to send the API key to ${url.origin}`);
  return ok(url);
}

/** Checks the path the request will really use: the URL parser resolves .. and turns backslashes into slashes. */
function resolve(config: Config, path: string): Result<{ url: URL; apiPath: string }> {
  if (/[?#]/.test(path)) return usageError(`Pass query parameters as name=value after the path, not inside "${path}"`);
  const relative = path.replace(/^[\\/]+/, "");
  const target = apiUrl(config, relative.startsWith("api/") ? `/${relative}` : `/api/v2/${relative}`);
  if (!target.ok) return target;
  const url = target.value;
  if (!url.pathname.startsWith(`${config.basePath}/api/`)) {
    return usageError(`${path} resolves to ${url.pathname}, which is outside ${config.basePath}/api/`);
  }
  const apiPath = url.pathname.slice(config.basePath.length);
  if (isOAuthPath(apiPath)) return usageError("Use connect to start OAuth. The get command only reads data.");
  return ok({ url, apiPath });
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

async function requestJson(config: Config, url: URL, write?: Write): Promise<Result<unknown>> {
  const networkError = (error: unknown) =>
    requestError("network_error", `Could not read ${url.pathname} from ${url.origin}: ${String(error)}`);
  let response: Response;
  try {
    response = await fetchReconnecting(url, {
      ...(write && { method: write.method, body: write.body }),
      headers: {
        authorization: `Bearer ${config.apiKey}`,
        accept: "application/json",
        ...(write?.body !== undefined && { "content-type": "application/json" }),
        ...(write?.idempotencyKey && { "idempotency-key": write.idempotencyKey }),
      },
      // A followed redirect would resend the API key to a path the OAuth check never saw.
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
  const body = parseJson(text);
  if (!response.ok) {
    const apiError = ApiError(body);
    return {
      ok: false,
      failure: {
        exitCode: 1,
        body: apiError instanceof type.errors ? { error: { code: `http_${response.status}`, message: text || response.statusText } } : apiError,
      },
    };
  }
  if (body === undefined) return requestError("invalid_response", `${url.pathname} did not return JSON`);
  return ok(body);
}

const ApiError = type({ error: { code: "string", message: "string" } });
const Page = type({ items: "unknown[]", meta: { "nextCursor?": "string" } });

async function readAllPages(config: Config, url: URL, maxItems: number): Promise<Result<unknown>> {
  const items: unknown[] = [];
  const cursors = new Set(url.searchParams.getAll("cursor"));
  for (;;) {
    const response = await requestJson(config, url);
    if (!response.ok) return response;
    const page = Page(response.value);
    if (page instanceof type.errors) {
      return requestError("not_paged", `${url.pathname} does not return pages of items, so --all does not apply`);
    }
    items.push(...page.items);
    const next = page.meta.nextCursor;
    if (next !== undefined && cursors.has(next)) {
      return requestError("repeated_cursor", `${url.pathname} returned the cursor ${next} twice`);
    }
    if (next === undefined || items.length >= maxItems) {
      return ok({ ...page, items, meta: { ...page.meta, count: items.length } });
    }
    cursors.add(next);
    url.searchParams.set("cursor", next);
  }
}

async function read(config: Config, command: GetCommand): Promise<Result<unknown>> {
  const target = resolve(config, command.path);
  if (!target.ok) return target;
  const { url } = target.value;
  for (const [name, value] of command.params) url.searchParams.append(name, value);
  return command.all ? readAllPages(config, url, command.maxItems) : requestJson(config, url);
}

const Parameter = type({
  name: "string",
  in: "string",
  "required?": "boolean",
  "description?": "string",
  "schema?": "object",
});
const Operation = type({ "summary?": "string", "description?": "string", "parameters?": Parameter.array() });
const OpenApi = type({ paths: { "[string]": { "get?": Operation } } });

const templatePattern = (template: string) =>
  new RegExp(`^${template.split(/\{[^}]+\}/).map((literal) => literal.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("[^/]+")}$`);

async function describeEndpoints(config: Config, path: string | undefined): Promise<Result<unknown>> {
  const specUrl = apiUrl(config, "/openapi");
  if (!specUrl.ok) return specUrl;
  const spec = await requestJson(config, specUrl.value);
  if (!spec.ok) return spec;
  const doc = OpenApi(spec.value);
  if (doc instanceof type.errors) return requestError("invalid_openapi", `The API's OpenAPI document is not readable: ${doc.summary}`);
  const reads = Object.entries(doc.paths).flatMap(([template, item]) =>
    item.get !== undefined && !isOAuthPath(template) ? [{ template, operation: item.get }] : [],
  );

  if (path === undefined) {
    return ok({
      endpoints: reads.map(({ template, operation }) => ({
        path: template,
        summary: operation.summary,
        parameters: (operation.parameters ?? []).map((parameter) => parameter.name),
      })),
    });
  }

  const wanted = resolve(config, path);
  if (!wanted.ok) return wanted;
  const wantedPath = wanted.value.apiPath;
  const match =
    reads.find(({ template }) => template === wantedPath) ??
    reads.find(({ template }) => templatePattern(template).test(wantedPath));
  if (match === undefined) return usageError(`No read endpoint matches ${wantedPath}. Run aqt-health endpoints to list them.`);
  return ok({
    path: match.template,
    summary: match.operation.summary,
    description: match.operation.description,
    parameters: (match.operation.parameters ?? []).map(({ name, in: location, required, description, schema }) => ({
      name,
      in: location,
      required: required ?? false,
      description,
      schema,
    })),
  });
}

function report(io: Io, failure: Failure): number {
  io.err(`${JSON.stringify(failure.body)}\n`);
  return failure.exitCode;
}

const IngestionSummary = type({ duplicateBatch: "boolean", ingestionRecordsStored: "number" });
const Accounts = type({ accounts: type({ providerInstanceId: "string", status: "string" }).array() });

async function schedule(config: Config, command: Extract<Command, { kind: "schedule" }>): Promise<Result<unknown>> {
  const path = `providers/${command.provider}/accounts`;
  let id = command.instance ?? (command.provider === "hevy" ? "hevy-me" : undefined);
  if (!id) {
    const list = resolve(config, path);
    if (!list.ok) return list;
    const response = await requestJson(config, list.value.url);
    if (!response.ok) return response;
    const result = Accounts(response.value);
    if (result instanceof type.errors) return requestError("invalid_response", "The server did not return provider accounts");
    const connected = result.accounts.filter(a => a.status === "connected");
    if (connected.length !== 1) {
      return usageError(`Found ${connected.length} connected accounts. Check status ${command.provider} and pass providerInstanceId=...`);
    }
    id = connected[0]?.providerInstanceId;
  }
  if (!id || !identifier.test(id)) return requestError("invalid_response", "Invalid provider account ID");
  const target = resolve(config, `${path}/${id}/scheduled-sync`);
  if (!target.ok) return target;
  return requestJson(config, target.value.url, command.request);
}

async function importHealthConnect(file: string, config?: Config): Promise<Result<unknown>> {
  const counts: Record<string, number> = {};
  const importId = crypto.randomUUID();
  let batches = 0;
  let stored = 0;
  let duplicateBatches = 0;
  const target = config && resolve(config, "ingestion/batches");
  if (target && !target.ok) return target;
  try {
    for await (const { dataType, records, sourceCount, providerInstanceId } of healthConnectBatches(file)) {
      counts[dataType] = (counts[dataType] ?? 0) + sourceCount;
      if (!config || !target) continue;
      const payload = records.join(",");
      const header = {
        provider: "health_connect",
        providerInstanceId,
        batchExternalId: `health-connect:${importId}:${batches}`,
        ingestedAt: new Date().toISOString(),
        sourcePayload: { format: "health_connect_export.db", dataType },
      };
      const body = `${JSON.stringify(header).slice(0, -1)},"records":[${payload}]}`;
      const response = await requestJson(config, target.value.url, { method: "POST", body });
      if (!response.ok) return response;
      const result = IngestionSummary(response.value);
      if (result instanceof type.errors) return requestError("invalid_response", "The server did not return an ingestion summary");
      batches++;
      if (result.duplicateBatch) duplicateBatches++;
      stored += result.ingestionRecordsStored;
    }
    return ok(config ? { counts, batches, stored, duplicateBatches } : { preview: true, counts });
  } catch (error) {
    return requestError("import_failed", `Could not import Health Connect after ${batches} batches. ${String(error)}`);
  }
}

async function execute(command: Exclude<Command, { kind: "help" }>, env: Env): Promise<Result<unknown>> {
  if (command.kind === "import" && !command.apply) return importHealthConnect(command.file);
  const config = readConfig(env);
  if (!config.ok) return config;
  switch (command.kind) {
    case "connect": {
      const target = apiUrl(config.value, `/api/v2/providers/${command.provider}/oauth/start`);
      if (!target.ok) return target;
      return requestJson(config.value, target.value);
    }
    case "schedule":
      return schedule(config.value, command);
    case "endpoints":
      return describeEndpoints(config.value, command.path);
    case "get":
      return read(config.value, command);
    case "write": {
      const target = resolve(config.value, command.path);
      if (!target.ok) return target;
      return requestJson(config.value, target.value.url, command.request);
    }
    case "import":
      return importHealthConnect(command.file, config.value);
  }
}

export async function run(argv: string[], env: Env, io: Io): Promise<number> {
  const command = parseCommand(argv, env);
  if (!command.ok) return report(io, command.failure);
  if (command.value.kind === "help") {
    io.out(HELP);
    return 0;
  }
  const result = await execute(command.value, env);
  if (!result.ok) return report(io, result.failure);
  io.out(`${JSON.stringify(result.value, null, command.value.pretty ? 2 : undefined)}\n`);
  return 0;
}
