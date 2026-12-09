import { type ParseArgsOptionsConfig, parseArgs } from "node:util";
import { type } from "arktype";

export type Io = { out: (text: string) => void; err: (text: string) => void };
export type Env = Readonly<Record<string, string | undefined>>;

const DEFAULT_URL = "http://localhost:8080";
const DEFAULT_MAX_ITEMS = 50_000;

const HELP = `aqt-health reads health data from an aqt-health API and prints it as JSON.

Usage:
  aqt-health endpoints [path]            List the read endpoints, or one endpoint's parameters
  aqt-health get <path> [name=value]...  Read one endpoint
    --all             Follow meta.nextCursor and return every page as one items array;
                      add limit=5000 to read a big range in fewer requests
    --max-items <n>   With --all, stop once at least n items are read (default ${DEFAULT_MAX_ITEMS});
                      meta.nextCursor then continues the read
  --pretty            Indent the JSON

<path> is an API path with or without /api/v2, for example steps/daily or metrics/heart_rate/daily.
Query parameters are name=value pairs:
  aqt-health get steps/daily fromDate=2026-11-01 toDate=2026-11-07 timezone=Europe/Berlin

Environment:
  AQT_HEALTH_URL       API base URL (default ${DEFAULT_URL})
  AQT_HEALTH_API_KEY   API key, sent as a bearer token (required)

Output is JSON on stdout. Errors are JSON on stderr ({"error":{"code":...,"message":...}}),
with exit code 1 for a failed request and 2 for a usage error.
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
type Command = { kind: "help" } | { kind: "endpoints"; path: string | undefined; pretty: boolean } | GetCommand;

const options = {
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

function parseCommand(argv: string[]): Result<Command> {
  const flags = parseFlags(argv);
  if (!flags.ok) return flags;
  const { values, positionals } = flags.value;
  const [name, ...rest] = positionals;
  if (values.help || name === undefined || name === "help") return ok({ kind: "help" });

  if (name === "endpoints") {
    if (rest.length > 1 || values.all || values["max-items"] !== undefined) {
      return usageError("endpoints takes at most one path, and no --all or --max-items");
    }
    return ok({ kind: "endpoints", path: rest[0], pretty: values.pretty });
  }
  if (name !== "get") return usageError(`Unknown command "${name}". The commands are endpoints and get.`);

  const [path, ...pairs] = rest;
  if (path === undefined) return usageError("get needs a path, for example: aqt-health get steps/daily date=2026-11-01");
  const params: Array<readonly [string, string]> = [];
  for (const pair of pairs) {
    const separator = pair.indexOf("=");
    if (separator <= 0) return usageError(`Expected a query parameter as name=value, got "${pair}"`);
    params.push([pair.slice(0, separator), pair.slice(separator + 1)]);
  }

  const maxItemsText = values["max-items"];
  if (maxItemsText !== undefined && !values.all) return usageError("--max-items only applies with --all");
  const maxItems = maxItemsText === undefined ? DEFAULT_MAX_ITEMS : Number(maxItemsText);
  if (!Number.isSafeInteger(maxItems) || maxItems < 1) return usageError("--max-items must be a positive whole number");

  return ok({ kind: "get", path, params, all: values.all, maxItems, pretty: values.pretty });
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
  if (isOAuthPath(apiPath)) return usageError("OAuth endpoints change provider connections, and this CLI only reads");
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

async function requestJson(config: Config, url: URL): Promise<Result<unknown>> {
  const networkError = (error: unknown) =>
    requestError("network_error", `Could not read ${url.pathname} from ${url.origin}: ${String(error)}`);
  let response: Response;
  try {
    response = await fetchReconnecting(url, {
      headers: { authorization: `Bearer ${config.apiKey}`, accept: "application/json" },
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

export async function run(argv: string[], env: Env, io: Io): Promise<number> {
  const command = parseCommand(argv);
  if (!command.ok) return report(io, command.failure);
  if (command.value.kind === "help") {
    io.out(HELP);
    return 0;
  }
  const config = readConfig(env);
  if (!config.ok) return report(io, config.failure);

  const result =
    command.value.kind === "endpoints"
      ? await describeEndpoints(config.value, command.value.path)
      : await read(config.value, command.value);
  if (!result.ok) return report(io, result.failure);
  io.out(`${JSON.stringify(result.value, null, command.value.pretty ? 2 : undefined)}\n`);
  return 0;
}
