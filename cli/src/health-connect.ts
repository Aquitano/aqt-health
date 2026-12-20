import { Database } from "bun:sqlite";
import { closeSync, mkdtempSync, openSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Unzip, UnzipInflate } from "fflate";

type Row = Record<string, string | number | Uint8Array | null>;
type Table = { name: string; columns: Set<string> };
type Child = { name: string; parent: string; key: string; target: string };
type Batch = { providerInstanceId: string; dataType: string; records: string[]; sourceCount: number; bytes: number };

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
      sets: [{ type: "segment", reps: repetitions_count, durationSeconds }],
    }];
  });
}

function encode(value: Row[string] | undefined) {
  return value instanceof Uint8Array ? Buffer.from(value).toString("hex") : value;
}

function* metrics(dataType: string, id: string, startAt: string, endAt: string | undefined, row: Row, samples: Record<string, Row[]>) {
  const providerRecordId = `${id}:metric`;
  const scalar = (metricType: string, value: number) => ({ type: "scalar", providerRecordId, measuredAt: startAt, metricType, value });
  switch (dataType) {
    case "weight":
      if (typeof row.weight === "number" && row.weight > 0) yield scalar("weight", row.weight / 1000);
      break;
    case "height":
      if (typeof row.height === "number" && row.height > 0) yield scalar("height", row.height * 100);
      break;
    case "bone-mass":
      if (typeof row.mass === "number" && row.mass > 0) yield scalar("bone_mass", row.mass / 1000);
      break;
    case "body-fat":
    case "oxygen-saturation":
      if (typeof row.percentage === "number" && row.percentage >= 0 && row.percentage <= 100) {
        yield scalar(dataType.replace("-", "_"), row.percentage);
      }
      break;
    case "vo2-max": {
      const value = row.vo2_milliliters_per_minute_kilogram;
      if (typeof value === "number" && value > 0) yield scalar("vo2_max", value);
      break;
    }
    case "respiratory-rate":
      if (typeof row.rate === "number" && row.rate >= 5 && row.rate <= 80) yield scalar("respiratory_rate", row.rate);
      break;
    case "resting-heart-rate": {
      const bpm = row.beats_per_minute;
      if (typeof bpm === "number" && bpm >= 25 && bpm <= 250) yield { ...scalar("heart_rate", bpm), context: "resting" };
      break;
    }
    case "blood-pressure": {
      if (typeof row.systolic !== "number" || typeof row.diastolic !== "number") break;
      const systolicMmhg = Math.round(row.systolic);
      const diastolicMmhg = Math.round(row.diastolic);
      if (systolicMmhg >= 60 && systolicMmhg <= 300 && diastolicMmhg >= 30 && diastolicMmhg <= 200 && systolicMmhg > diastolicMmhg) {
        yield { type: "blood_pressure", providerRecordId, measuredAt: startAt, systolicMmhg, diastolicMmhg };
      }
      break;
    }
    case "steps":
      if (row.count === 0) {
        yield { type: "step_interval_deletion", providerRecordId, deletedAt: startAt };
      } else if (endAt && endAt > startAt && typeof row.count === "number" && row.count > 0) {
        yield { type: "step_interval", providerRecordId, startAt, endAt, steps: row.count };
      }
      break;
    case "sleep-session": {
      // The server stores sleep in whole seconds and refuses a session or stage shorter than one.
      if (!endAt || Date.parse(endAt) - Date.parse(startAt) < 1000) break;
      const names = ["unknown", "awake", "asleep", "awake", "light", "deep", "rem", "awake"];
      const stages = (samples.sleep_stages_table ?? []).flatMap(({ stage_type, stage_start_time, stage_end_time }) => {
        if (typeof stage_type !== "number" || typeof stage_start_time !== "number" || typeof stage_end_time !== "number") return [];
        const from = new Date(stage_start_time).toISOString();
        const to = new Date(stage_end_time).toISOString();
        if (stage_end_time - stage_start_time < 1000 || from < startAt || to > endAt) return [];
        return [{ stage: names[stage_type] ?? "unknown", startAt: from, endAt: to }];
      });
      yield { type: "sleep_session", providerRecordId, startAt, endAt, stages };
      break;
    }
  }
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
      const data = {
        ...row,
        package_name: app,
        device: typeof row.device_info_id === "number" ? devices.get(row.device_info_id) : undefined,
        ...samples,
      };
      const base = {
        providerRecordId: `${dataType}:${uuid}`,
        startAt: new Date(time).toISOString(),
        endAt: typeof row.end_time === "number" ? new Date(row.end_time).toISOString() : undefined,
      };
      const record = dataType === "exercise-session"
        ? {
            ...base, type: "workout",
            title: typeof row.title === "string" && row.title.trim() ? row.title : "Exercise session",
            activityType: `health-connect:${row.exercise_type}`, notes: row.notes,
            exercises: exercises(samples.exercise_segments_table ?? []), details: data,
          }
        : { ...base, type: "data_point", dataType, data };
      const providerInstanceId = app ? `health-connect:${app}` : "health-connect-export";
      yield { dataType, providerInstanceId, record, source: true };
      for (const metric of metrics(dataType, base.providerRecordId, base.startAt, base.endAt, row, samples)) {
        yield { dataType, providerInstanceId, record: metric, source: false };
      }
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
      const { providerInstanceId } = item;
      const json = JSON.stringify(item.record, (_, value: unknown) => value instanceof Uint8Array ? encode(value) : value);
      const bytes = Buffer.byteLength(json);
      let batch = pending.get(providerInstanceId);
      if (!batch || batch.records.length >= 500 || batch.bytes + bytes > 4_000_000) {
        if (batch) yield batch;
        batch = { providerInstanceId, dataType, sourceCount: 0, bytes: 0, records: [] };
        pending.set(providerInstanceId, batch);
      }
      if (item.source) batch.sourceCount++;
      batch.records.push(json);
      batch.bytes += bytes;
    }
    yield* pending.values();
  } finally {
    if (dir) rmSync(dir, { recursive: true, force: true });
  }
}
