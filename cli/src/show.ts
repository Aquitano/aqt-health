import { type } from "arktype";

// What people see in a terminal. Agents and pipes get the JSON instead.

/** Turns an answer into text, or into nothing when it does not have the expected form. */
export type Show = (value: unknown) => string | undefined;

const Source = type({ provider: "string", account: "string" });
const Value = type({ metric: "string", "date?": "string", unit: "string", value: "number", "usual?": "number", "min?": "number", "max?": "number", "segment?": "string", source: Source });
const Night = type({
  date: "string",
  start: "string",
  end: "string",
  isMain: "boolean",
  "summary?": { "asleepSeconds?": "number", "deepSeconds?": "number", "remSeconds?": "number", "awakeSeconds?": "number" },
});
const Workout = type({ title: "string", start: "string", end: "string" });

/** Text of a provider can hold control characters, which would reach the terminal as commands. */
const plain = (text: string) => text.replace(/\p{C}/gu, " ").trim();
const bold = (text: string) => `\x1b[1m${text}\x1b[22m`;
const dim = (text: string) => `\x1b[2m${text}\x1b[22m`;
const width = (text: string) => Bun.stringWidth(text);

const time = (iso: string) => new Date(iso).toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" });
const weekday = (date: string) => `${new Date(`${date}T12:00:00Z`).toLocaleDateString("en-GB", { weekday: "short", timeZone: "UTC" })} ${date}`;
const number = (value: number, digits = 0) => value.toLocaleString("en-US", { minimumFractionDigits: digits, maximumFractionDigits: digits });

function duration(seconds: number): string {
  const minutes = Math.round(seconds / 60);
  return minutes < 60 ? `${minutes}m` : `${Math.floor(minutes / 60)}h ${String(minutes % 60).padStart(2, "0")}m`;
}

function ago(iso: string, now = Date.now()): string {
  const minutes = Math.floor((now - Date.parse(iso)) / 60_000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes}m ago`;
  return minutes < 48 * 60 ? `${Math.floor(minutes / 60)}h ago` : `${Math.floor(minutes / 1440)} days ago`;
}

function amount(value: number, unit: string): string {
  if (unit === "count") return number(value);
  if (unit === "m" && value >= 1000) return `${number(value / 1000, 1)} km`;
  const digits = Number.isInteger(value) || ["bpm", "ms", "kcal", "min"].includes(unit) ? 0 : 1;
  return `${number(value, digits)} ${unit}`;
}

const names: Readonly<Record<string, string>> = { nightly_hrv_rmssd: "HRV at night", vo2_max: "VO2 max" };
const nameOf = (metric: string) => names[metric] ?? metric.replaceAll("_", " ").replace(/^./, (letter) => letter.toUpperCase());

/** The part of the body that a value is about, such as the left arm. */
const segment = (value: { segment?: string }) => (value.segment ? value.segment.replaceAll("_", " ") : "");

/** Lines up columns, and leaves out those that are empty in every row. */
function table(header: string[], rows: string[][], right: number[] = []): string {
  const used = header.flatMap((_, column) => (rows.some((row) => row[column]) ? [column] : []));
  const widths = used.map((column) => Math.max(...[header, ...rows].map((row) => width(row[column] ?? ""))));
  const line = (row: string[]) =>
    used
      .map((column, at) => {
        const cell = row[column] ?? "";
        const space = " ".repeat((widths[at] ?? 0) - width(cell));
        return right.includes(column) ? space + cell : cell + space;
      })
      .join("  ")
      .trimEnd();
  const title = header.some(Boolean) ? [dim(line(header))] : [];
  return [...title, ...rows.map(line)].join("\n");
}

/** Shows a value of the expected form. A newer server may answer something else, which then stays JSON. */
const showing =
  <T>(read: (value: unknown) => T | type.errors, show: (value: T) => string): Show =>
  (value) => {
    const known = read(value);
    return known instanceof type.errors ? undefined : show(known);
  };

/** The server leaves the length out when the provider sent an impossible one. */
const asleep = (summary: (typeof Night.infer)["summary"]) => (summary?.asleepSeconds === undefined ? "" : duration(summary.asleepSeconds));

const nightRow = ({ date, start, end, summary }: typeof Night.infer) => [
  weekday(date),
  `${time(start)} to ${time(end)}`,
  asleep(summary),
  summary?.deepSeconds === undefined ? "" : duration(summary.deepSeconds),
  summary?.remSeconds === undefined ? "" : duration(summary.remSeconds),
];

function usual(value: number, usually: number | undefined, unit: string): string {
  if (usually === undefined) return "";
  const change = Math.round((value / usually - 1) * 100);
  const sign = change > 0 ? "+" : "";
  return dim(`usually ${unit === "s" ? duration(usually) : amount(usually, unit)}${change && usually ? `, ${sign}${change}%` : ""}`);
}

export const brief = showing(
  type({
    date: "string",
    "sleep?": type({ session: Night, "usualAsleepSeconds?": "number" }).or("null"),
    recovery: Value.array(),
    activity: Value.array(),
    "workouts?": Workout.array(),
  }),
  ({ date, sleep, recovery, activity, workouts = [] }) => {
    const seconds = sleep?.session.summary?.asleepSeconds;
    const night = seconds === undefined ? [] : [["Asleep", duration(seconds), usual(seconds, sleep?.usualAsleepSeconds, "s")]];
    const row = ({ metric, value, usual: usually, unit }: typeof Value.infer) => [nameOf(metric), amount(value, unit), usual(value, usually, unit)];
    // The newest value of the last three days counts, so it can be older than the night.
    const recovered = (value: typeof Value.infer) => {
      const [name = "", ...rest] = row(value);
      return [value.date && value.date !== date ? `${name} (${weekday(value.date).slice(0, 3)})` : name, ...rest];
    };
    const activities = workouts.map(({ title, start, end }) => [plain(title), duration((Date.parse(end) - Date.parse(start)) / 1000), dim(`at ${time(start)}`)]);
    const lastNight = [...night, ...recovery.map(recovered)];
    const dayBefore = [...activity.map(row), ...activities];
    // One table, so that both parts line up.
    const lines = table(["", "", ""], [...lastNight, ...dayBefore], [1]).split("\n").map((line) => `  ${line}`);
    return [
      bold(weekday(date)),
      ...(lastNight.length ? ["", `Last night${sleep ? dim(`  ${time(sleep.session.start)} to ${time(sleep.session.end)}`) : ""}`, ...lines.slice(0, lastNight.length)] : []),
      ...(dayBefore.length ? ["", "The day before", ...lines.slice(lastNight.length)] : []),
      ...(lastNight.length || dayBefore.length ? [] : ["", "Nothing was recorded."]),
    ].join("\n");
  },
);

export const day = showing(
  type({ date: "string", metrics: Value.array(), "sleep?": Night.array(), "workouts?": Workout.array() }),
  ({ date, metrics, sleep = [], workouts = [] }) => {
    const rows = [
      ...sleep.map(({ start, end, isMain, summary }) => [
        isMain ? "Sleep" : "Nap",
        asleep(summary),
        dim(`${time(start)} to ${time(end)}`),
      ]),
      ...metrics.map(({ metric, unit, value, min, max, source, ...rest }) => {
        const range = min !== undefined && max !== undefined && min !== max ? `${amount(min, unit)} to ${amount(max, unit)}, ` : "";
        return [[nameOf(metric), segment(rest)].filter(Boolean).join(", "), amount(value, unit), dim(`${range}${plain(source.provider)}`)];
      }),
      ...workouts.map(({ title, start, end }) => [plain(title), duration((Date.parse(end) - Date.parse(start)) / 1000), dim(`at ${time(start)}`)]),
    ];
    return `${bold(weekday(date))}\n\n${rows.length ? table(["", "", ""], rows, [1]) : "Nothing was recorded."}`;
  },
);

const Day = type({
  date: "string",
  metrics: { "[string]": "number" },
  "sleep?": { "asleepSeconds?": "number" },
  "workouts?": Workout.array(),
});
export const days = showing(type({ items: Day.array() }), ({ items }) => {
  const cell = (value: number | undefined, digits = 0) => (value === undefined ? "" : number(value, digits));
  const rows = items.map(({ date, metrics, sleep, workouts = [] }) => [
    weekday(date),
    cell(metrics.steps),
    sleep?.asleepSeconds === undefined ? "" : duration(sleep.asleepSeconds),
    cell(metrics.resting_heart_rate),
    cell(metrics.nightly_hrv_rmssd),
    cell(metrics.weight, 1),
    workouts.map(({ title }) => plain(title)).join(", "),
  ]);
  return rows.length ? table(["", "Steps", "Asleep", "Resting bpm", "HRV ms", "Weight kg", "Workouts"], rows, [1, 2, 3, 4, 5]) : "No days.";
});

export const sleep = showing(type({ items: Night.array() }), ({ items }) =>
  items.length ? table(["", "", "Asleep", "Deep", "REM", ""], items.map((night) => [...nightRow(night), night.isMain ? "" : "nap"]), [2, 3, 4]) : "No sleep in these days.",
);

export const workouts = showing(type({ items: type({ id: "string", title: "string", start: "string", end: "string" }).array() }), ({ items }) =>
  items.length
    ? table(
        ["", "", "Time", "ID"],
        items.map(({ id, title, start, end }) => [
          `${new Date(start).toLocaleDateString("en-CA")} ${time(start)}`,
          plain(title),
          duration((Date.parse(end) - Date.parse(start)) / 1000),
          dim(id),
        ]),
        [2],
      )
    : "No workouts in these days.",
);

const BAR = 32;
const Point = type({ "date?": "string", "at?": "string", "segment?": "string", value: "number" });
export const metric = showing(
  type({ metric: "string", unit: "string", aggregate: "string", resolution: "string", points: Point.array() }),
  ({ metric: code, unit, aggregate, resolution, points }) => {
    const title = `${bold(nameOf(code))}${dim(`  per ${resolution}`)}`;
    if (!points.length) return `${title}\n\nNothing was recorded.`;
    const values = points.map(({ value }) => value);
    const highest = Math.max(...values);
    const lowest = Math.min(...values);
    // Amounts get a bar from zero. Measurements such as weight hardly differ from there, so a dot shows where they
    // are between the lowest and the highest.
    const mark = (value: number) =>
      aggregate === "sum"
        ? "█".repeat(Math.round((value / (highest || 1)) * BAR))
        : `${" ".repeat(Math.round(((value - lowest) / (highest - lowest || 1)) * BAR))}●`;
    const when = ({ date, at }: typeof Point.infer) => {
      if (date) return resolution === "day" ? weekday(date) : date;
      return at ? `${new Date(at).toLocaleDateString("en-CA")} ${time(at)}` : "";
    };
    return `${title}\n\n${table(["", "", "", ""], points.map((point) => [when(point), segment(point), amount(point.value, unit), mark(point.value)]), [2])}`;
  },
);

const Stored = type({ source: Source, firstAt: "string", lastAt: "string" });
export const metrics = showing(
  type({ items: type({ code: "string", unit: "string", stored: Stored.array() }).array() }),
  ({ items }) => {
    const rows = items
      .filter(({ stored }) => stored.length)
      .map(({ code, unit, stored }) => [
        code,
        unit,
        stored.map(({ firstAt }) => firstAt.slice(0, 10)).sort()[0] ?? "",
        ago(stored.map(({ lastAt }) => lastAt).sort().at(-1) ?? ""),
        [...new Set(stored.map(({ source }) => plain(source.provider)))].join(", "),
      ]);
    return rows.length ? table(["Metric", "Unit", "Since", "Newest", "Sources"], rows) : "Nothing is stored yet.";
  },
);

const Stream = type({ code: "string", enabled: "boolean", failures: "number", "lastError?": "unknown" });
export const sources = showing(
  type({ items: type({ id: "number", provider: "string", account: "string", status: "string", "lastSuccessAt?": "string", streams: Stream.array() }).array() }),
  ({ items }) => {
    if (!items.length) return "No sources yet. Pair a phone with aqt-health connect, or an account with aqt-health connect <provider>.";
    const rows = items.map(({ id, provider, account, status, lastSuccessAt, streams }) => {
      const failing = streams.filter(({ enabled, failures }) => enabled && failures > 0).map(({ code }) => plain(code));
      return [
        String(id),
        plain(provider),
        plain(account),
        status === "needs_reauth" ? "connect it again" : failing.length ? `failing: ${failing.join(", ")}` : status.replaceAll("_", " "),
        lastSuccessAt ? ago(lastSuccessAt) : "never",
      ];
    });
    return table(["ID", "Source", "Account", "State", "Last data"], rows);
  },
);

export const keys = showing(
  type({ items: type({ id: "number", name: "string", role: "string", "lastUsedAt?": "string" }).array() }),
  ({ items }) => table(["ID", "Name", "Role", "Last used"], items.map(({ id, name, role, lastUsedAt }) => [String(id), plain(name), role, lastUsedAt ? ago(lastUsedAt) : "never"])),
);

export const connect = showing(type({ connected: "string" }).or({ authorizationUrl: "string" }), (result) =>
  "connected" in result
    ? `Connected as ${result.connected}. The first sync sends everything the phone has, and aqt-health sources shows what arrived.`
    : `Open this page to connect the account:\n${plain(result.authorizationUrl)}`,
);

export const login = showing(type({ url: "string", saved: "string" }), ({ url, saved }) => `Logged in to ${url}. The key is in ${saved}.\nTry aqt-health brief.`);

export const error = showing(
  type({ error: { message: "string", "details?": type({ field: "string", message: "string" }).array() } }),
  ({ error: { message, details = [] } }) => [message, ...details.map(({ field, message }) => `  ${field}: ${message}`)].map((line) => line.replace(/\p{C}/gu, " ")).join("\n"),
);
