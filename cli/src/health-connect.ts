import { Database } from "bun:sqlite";
import { closeSync, mkdtempSync, openSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Unzip, UnzipInflate } from "fflate";

type Row = Record<string, string | number | Uint8Array | null>;
type Table = { name: string; columns: Set<string> };
type Child = { name: string; parent: string; key: string; target: string };
type Batch = { account: string; dataType: string; records: string[]; bytes: number };

const maxDatabaseBytes = 2 * 1024 ** 3;

async function extractDatabase(zip: Bun.BunFile, path: string, maxBytes: number) {
  let complete = false;
  let written = 0;
  let fd: number | undefined;
  const unzip = new Unzip((file) => {
    if (file.name.split("/").pop() !== "health_connect_export.db") return;
    if (fd !== undefined) throw new Error("The backup contains multiple Health Connect databases");
    const output = openSync(path, "wx", 0o600);
    fd = output;
    file.ondata = (error, bytes, final) => {
      if (error) throw error;
      written += bytes.byteLength;
      if (written > maxBytes) throw new Error("The uncompressed database exceeds the ZIP import limit. Import the extracted .db file instead.");
      writeFileSync(output, bytes);
      complete = final;
    };
    file.start();
  });
  unzip.register(UnzipInflate);
  try {
    for await (const chunk of zip.stream()) {
      for (let offset = 0; offset < chunk.length; offset += 16384) unzip.push(chunk.subarray(offset, offset + 16384));
    }
    unzip.push(new Uint8Array(), true);
    if (!complete) throw new Error("The ZIP needs a complete health_connect_export.db");
  } finally {
    if (fd !== undefined) closeSync(fd);
  }
}

function schema(db: Database) {
  const tables = db.query<{ name: string }, []>(
    "SELECT name FROM sqlite_schema WHERE type = 'table' AND sql NOT LIKE 'CREATE VIRTUAL%' ORDER BY name",
  ).all().filter(({ name }) => /^[a-zA-Z0-9_]+$/.test(name));
  const records: Table[] = [];
  const children: Child[] = [];
  for (const { name } of tables) {
    const columns = new Set(db.query<{ name: string }, [string]>("SELECT name FROM pragma_table_info(?)").all(name).map(c => c.name));
    if (/record_?table$/i.test(name) && columns.has("row_id") && columns.has("uuid") && (columns.has("time") || columns.has("start_time"))) {
      records.push({ name, columns });
    }
    const keys = db.query<Omit<Child, "name">, [string]>(
      'SELECT "table" AS parent, "from" AS key, "to" AS target FROM pragma_foreign_key_list(?)',
    ).all(name);
    for (const link of keys) {
      if (!/^(parent_key|(?:block|step|goal)_parent_id)$/.test(link.key) || !/^\w+$/.test(link.target)) continue;
      children.push({ name, ...link });
    }
  }
  if (records.length === 0) throw new Error("No Health Connect record tables found in this database");
  const apps = new Map<number, string>();
  if (tables.some(t => t.name === "application_info_table")) {
    for (const app of db.query<{ row_id: number; package_name: string }, []>("SELECT row_id, package_name FROM application_info_table").iterate()) {
      apps.set(app.row_id, app.package_name);
    }
  }
  const devices = new Map<number, Row>();
  if (tables.some(t => t.name === "device_info_table")) {
    for (const { row_id, ...device } of db.query<Row & { row_id: number }, []>(
      "SELECT row_id, manufacturer, model, device_type FROM device_info_table",
    ).iterate()) devices.set(row_id, device);
  }
  return { records, children, apps, devices };
}

// Each child stream moves forward once, even when a backup contains millions of heart-rate samples.
function childStreams(db: Database, children: Child[], parent: string, joins = "", depth = 0) {
  const result: Array<{ name: string; take: (id: number) => Row[] }> = [];
  if (depth > 2) return result;
  for (const child of children.filter(c => c.parent === parent)) {
    const { name, key, target } = child;
    const join = `${joins} JOIN "${name}" ON "${name}"."${key}" = "${depth ? parent : "root"}"."${target}"`;
    const rows = db.query<Row & { root_id: number }, []>(
      `SELECT root.row_id AS root_id, "${name}".* FROM ${join} ORDER BY root.row_id, "${name}".rowid`,
    ).iterate();
    let next = rows.next();
    result.push({
      name,
      take(id) {
        const samples: Row[] = [];
        while (!next.done && next.value.root_id === id) {
          const { root_id, ...sample } = next.value;
          samples.push(sample);
          next = rows.next();
        }
        return samples;
      },
    });
    result.push(...childStreams(db, children, name, join, depth + 1));
  }
  return result;
}

const segmentNames = [
  "Unknown", "Barbell shoulder press", "Bench sit up", "Biking", "Stationary biking", "Dumbbell curl left arm",
  "Dumbbell curl right arm", "Dumbbell front raise", "Dumbbell lateral raise", "Dumbbell triceps extension left arm",
  "Dumbbell triceps extension right arm", "Dumbbell triceps extension two arm", "Elliptical", "Forward twist",
  "Pilates", "Rowing machine", "Running", "Treadmill running", "Stair climbing", "Stair climbing machine",
  "Stretching", "Open water swimming", "Pool swimming", "Upper twist", "Walking", "Wheelchair", "Arm curl",
  "Back extension", "Ball slam", "Bench press", "Burpee", "Crunch", "Deadlift", "Double arm triceps extension",
  "Dumbbell row", "Front raise", "Hip thrust", "Hula hoop", "Jumping jack", "Jump rope", "Kettlebell swing",
  "Lateral raise", "Lat pull down", "Leg curl", "Leg extension", "Leg press", "Leg raise", "Lunge", "Mountain climber",
  "Plank", "Pull up", "Punch", "Shoulder press", "Single arm triceps extension", "Sit up", "Squat", "Freestyle swimming",
  "Backstroke", "Breaststroke", "Butterfly", "Mixed swimming", "Other swimming", "High intensity interval training",
  "Weightlifting", "Other workout", "Yoga", "Rest", "Pause",
];

function exercises(segments: Row[]) {
  return segments.flatMap(({ segment_type, repetitions_count, segment_start_time, segment_end_time }) => {
    if (typeof segment_type !== "number" || segment_type === 66 || segment_type === 67) return [];
    const durationSeconds = typeof segment_start_time === "number" && typeof segment_end_time === "number"
      ? (segment_end_time - segment_start_time) / 1000 : undefined;
    return [{
      title: segmentNames[segment_type] ?? `Segment ${segment_type}`,
      sets: [{ type: "segment", reps: repetitions_count ?? undefined, durationSeconds }],
    }];
  });
}

function encode(value: Row[string] | undefined) {
  return value instanceof Uint8Array ? Buffer.from(value).toString("hex") : value;
}

type Times = { start: string; end: string | undefined };
type Samples = Record<string, Row[]>;

/** How a column of Health Connect becomes a metric. Its units are grams, metres, calories, litres and watts. */
type Column = { metric: string; column: string; times?: number; context?: string };
const columns: Record<string, Column> = {
  weight: { metric: "weight", column: "weight", times: 0.001 },
  height: { metric: "height", column: "height", times: 100 },
  "bone-mass": { metric: "bone_mass", column: "mass", times: 0.001 },
  "lean-body-mass": { metric: "fat_free_mass", column: "mass", times: 0.001 },
  "body-fat": { metric: "body_fat", column: "percentage" },
  "oxygen-saturation": { metric: "oxygen_saturation", column: "percentage" },
  "vo2-max": { metric: "vo2_max", column: "vo2_milliliters_per_minute_kilogram" },
  "respiratory-rate": { metric: "respiratory_rate", column: "rate" },
  "resting-heart-rate": { metric: "resting_heart_rate", column: "beats_per_minute" },
  "heart-rate-variability-rmssd": { metric: "hrv_rmssd", column: "heart_rate_variability_millis" },
  "body-temperature": { metric: "core_body_temperature", column: "temperature" },
  "basal-metabolic-rate": { metric: "basal_metabolic_rate", column: "basal_metabolic_rate", times: 86_400 / 4_184 },
  steps: { metric: "steps", column: "count" },
  distance: { metric: "distance", column: "distance" },
  "floors-climbed": { metric: "floors", column: "floors" },
  "elevation-gained": { metric: "elevation_gain", column: "elevation" },
  "active-calories-burned": { metric: "active_energy", column: "energy", times: 0.001 },
  "total-calories-burned": { metric: "total_energy", column: "energy", times: 0.001 },
  hydration: { metric: "water_intake", column: "volume", times: 1000 },
};
/** Types with many values per record, by the table that has them. */
const series: Record<string, Column & { table: string; range: [number, number] }> = {
  "heart-rate": { metric: "heart_rate", table: "heart_rate_record_series_table", column: "beats_per_minute", range: [25, 250] },
  speed: { metric: "speed", table: "speed_record_table", column: "speed", range: [0, Infinity] },
};
const stageNames = ["unknown", "awake", "asleep", "awake", "light", "deep", "rem", "awake"];

const iso = (millis: number) => new Date(millis).toISOString();
// Scaling 74.5 kg from 74500 g must not give 74.50000000000001.
const scale = (value: number, times = 1) => Number((value * times).toFixed(6));

/** The facts of a record, or nothing for a type that is kept as it is. */
function facts(dataType: string, { start, end }: Times, row: Row, samples: Samples): object[] | undefined {
  const single = columns[dataType];
  if (single) {
    const value = row[single.column];
    // An amount of zero says nothing, and a measurement of zero did not happen.
    if (typeof value !== "number" || value === 0) return [];
    const time = end ? { type: "interval", start, end } : { type: "sample", at: start };
    return [{ ...time, metric: single.metric, value: scale(value, single.times) }];
  }
  const many = series[dataType];
  if (many) {
    const [min, max] = many.range;
    return (samples[many.table] ?? []).flatMap((sample) => {
      const { epoch_millis: at, [many.column]: value } = sample;
      // The server refuses a record with an impossible value, and one bad reading should not cost the day.
      return typeof at === "number" && typeof value === "number" && value >= min && value <= max ? [{ type: "sample", metric: many.metric, at: iso(at), value }] : [];
    });
  }
  if (dataType === "blood-pressure") {
    return (["systolic", "diastolic"] as const).flatMap((part) => {
      const value = row[part];
      return typeof value === "number" ? [{ type: "sample", metric: `blood_pressure_${part}`, at: start, value }] : [];
    });
  }
  if (dataType === "sleep-session" && end) {
    const stages = (samples.sleep_stages_table ?? []).flatMap(({ stage_type, stage_start_time, stage_end_time }) => {
      if (typeof stage_type !== "number" || typeof stage_start_time !== "number" || typeof stage_end_time !== "number") return [];
      const [from, to] = [iso(stage_start_time), iso(stage_end_time)];
      if (from < start || to > end || from >= to) return [];
      return [{ stage: stageNames[stage_type] ?? "unknown", start: from, end: to }];
    });
    // Some apps record only that someone slept.
    return [{ type: "sleep", start, end, data: { stages: stages.length ? stages : [{ stage: "asleep", start, end }] } }];
  }
  return undefined;
}

function* recordsFromDatabase(db: Database) {
  const { records, children, apps, devices } = schema(db);
  for (const { name, columns } of records) {
    const dataType = name.replace(/_?record_?table$/i, "").replace(/([a-z])([A-Z])/g, "$1-$2").replaceAll("_", "-").toLowerCase();
    const streams = childStreams(db, children, name, `"${name}" AS root`);
    for (const row of db.query<Row & { row_id: number }, []>(`SELECT * FROM "${name}" ORDER BY row_id`).iterate()) {
      const uuid = encode(row.uuid);
      const time = columns.has("time") ? row.time : row.start_time;
      if (!uuid || typeof time !== "number") throw new Error(`Missing UUID or time in ${name} row ${row.row_id}`);
      const samples = Object.fromEntries(streams.map(stream => [stream.name, stream.take(row.row_id)]));
      const app = typeof row.app_info_id === "number" ? apps.get(row.app_info_id) : undefined;
      const times = { start: iso(time), end: typeof row.end_time === "number" ? iso(row.end_time) : undefined };
      const data = {
        ...row,
        package_name: app,
        device: typeof row.device_info_id === "number" ? devices.get(row.device_info_id) : undefined,
        ...samples,
      };
      const whole = dataType === "exercise-session"
        ? {
            type: "workout", start: times.start, end: times.end,
            data: {
              title: typeof row.title === "string" && row.title.trim() ? row.title : "Exercise session",
              activity: `health-connect:${row.exercise_type}`, notes: row.notes ?? undefined,
              exercises: exercises(samples.exercise_segments_table ?? []), details: data,
            },
          }
        : { type: "document", kind: dataType, ...times, data };
      const record = { key: `${dataType}:${uuid}`, facts: facts(dataType, times, row, samples) ?? [whole] };
      yield { dataType, account: app ?? "export", record };
    }
  }
}

/** Streams Android backup records from a SQLite database or its scheduled export ZIP. */
export async function* healthConnectBatches(file: string, maxBytes = maxDatabaseBytes) {
  const input = Bun.file(file);
  const zipped = await input.slice(0, 2).text() === "PK";
  const dir = zipped ? mkdtempSync(join(tmpdir(), "aqt-health-")) : undefined;
  try {
    const path = dir ? join(dir, "health_connect_export.db") : file;
    if (dir) await extractDatabase(input, path, maxBytes);
    using db = new Database(path, { readonly: true });
    db.run("PRAGMA trusted_schema = OFF");
    const pending = new Map<string, Batch>();
    let dataType = "";
    for (const item of recordsFromDatabase(db)) {
      if (item.dataType !== dataType) {
        yield* pending.values();
        pending.clear();
        dataType = item.dataType;
      }
      const { account } = item;
      const json = JSON.stringify(item.record, (_, value: unknown) => value instanceof Uint8Array ? encode(value) : value);
      const bytes = Buffer.byteLength(json);
      let batch = pending.get(account);
      if (!batch || batch.records.length >= 500 || batch.bytes + bytes > 4_000_000) {
        if (batch) yield batch;
        batch = { account, dataType, bytes: 0, records: [] };
        pending.set(account, batch);
      }
      batch.records.push(json);
      batch.bytes += bytes;
    }
    yield* pending.values();
  } finally {
    if (dir) rmSync(dir, { recursive: true, force: true });
  }
}
