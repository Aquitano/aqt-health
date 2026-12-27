import { mkdir, rename, writeFile } from "node:fs/promises";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import { type } from "arktype";

export type Env = Readonly<Record<string, string | undefined>>;

const Saved = type({ url: "string", apiKey: "string" });

export const savedPath = (env: Env) => join(env.XDG_CONFIG_HOME || join(env.HOME || homedir(), ".config"), "aqt-health", "login.json");

/** What `login` saved, or nothing when there is no usable file. */
export async function readSaved(env: Env): Promise<typeof Saved.infer | undefined> {
  try {
    const saved = Saved(await Bun.file(savedPath(env)).json());
    return saved instanceof type.errors ? undefined : saved;
  } catch {
    return undefined;
  }
}

/** Writes the login where only the user can read it. */
export async function save(env: Env, login: typeof Saved.infer): Promise<void> {
  const path = savedPath(env);
  await mkdir(dirname(path), { recursive: true, mode: 0o700 });
  // Renamed when it is complete, so a write that fails leaves the old login.
  const draft = `${path}.${process.pid}`;
  await writeFile(draft, `${JSON.stringify(login, null, 2)}\n`, { mode: 0o600, flag: "wx" });
  await rename(draft, path);
}
