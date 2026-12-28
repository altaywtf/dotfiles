import { DatabaseSync } from "node:sqlite";
import {
  mkdirSync,
  lstatSync,
  readdirSync,
  openSync,
  closeSync,
  readSync,
  writeSync,
  fstatSync,
} from "node:fs";
import { dirname, isAbsolute, join, relative } from "node:path";
import { homedir } from "node:os";
import { pathToFileURL } from "node:url";
import { snapshotHistory, snapshotProjects } from "./transcript-history.ts";

function directory(path: string) {
  const entry = lstatSync(path, { throwIfNoEntry: false });

  if (entry && !entry.isDirectory()) {
    throw new Error("Expected a real source directory");
  }

  return Boolean(entry);
}

function openCode(source: string, destination: string) {
  if (!lstatSync(source).isFile()) {
    throw new Error("Expected an OpenCode database");
  }

  mkdirSync(dirname(destination), { recursive: true });
  const output = new DatabaseSync(destination, { timeout: 5000 });

  try {
    output.prepare("ATTACH DATABASE ? AS source").run(`${pathToFileURL(source).href}?mode=ro`);
    output.exec(`BEGIN;
      CREATE TABLE main.session_v2 AS SELECT id,directory,parent_id FROM source.session_v2;
      CREATE TABLE main.session_message AS SELECT id,session_id,seq,type,time_created,time_updated,
        json_remove(data,'$.native','$.credentialID') AS data FROM source.session_message;
      CREATE TABLE main.session_part AS SELECT session_id,message_id,ordinal,time_updated,
        json_remove(data,'$.native') AS data FROM source.session_part;
      CREATE INDEX main.parts ON session_part(message_id,ordinal);
      COMMIT;`);

    if (output.prepare("PRAGMA main.integrity_check").get()?.integrity_check !== "ok") {
      throw new Error("Invalid OpenCode snapshot");
    }

    const count = output.prepare("SELECT count(*) AS n FROM main.session_message").get()?.n;

    if (!count) {
      throw new Error("Empty OpenCode snapshot");
    }

    return count;
  } finally {
    output.close();
  }
}

function jsonLines(source: string, destination: string): number {
  if (!directory(source)) {
    return 0;
  }

  let files = 0;

  for (const entry of readdirSync(source, { withFileTypes: true })) {
    const from = join(source, entry.name);
    const to = join(destination, entry.name);

    if (entry.isSymbolicLink()) {
      throw new Error("Linked transcript source");
    }

    if (entry.isDirectory()) {
      files += jsonLines(from, to);
      continue;
    }

    if (!entry.isFile() || !entry.name.endsWith(".jsonl")) {
      continue;
    }

    const fd = openSync(from, "r");

    try {
      const size = fstatSync(fd).size;

      if (!size) {
        continue;
      }

      mkdirSync(destination, { recursive: true });
      const out = openSync(to, "wx", 0o600);

      try {
        const buffer = Buffer.alloc(1024 * 1024);
        let tail = Buffer.alloc(0);

        for (let left = size; left > 0;) {
          const n = readSync(fd, buffer, 0, Math.min(left, buffer.length), null);

          if (!n) {
            throw new Error("Transcript truncated during snapshot");
          }

          left -= n;
          const chunk = Buffer.concat([tail, buffer.subarray(0, n)]);
          let start = 0;

          for (let end = chunk.indexOf(10); end >= 0; end = chunk.indexOf(10, start)) {
            validateLine(chunk.subarray(start, end));
            start = end + 1;
          }

          tail = chunk.subarray(start);

          if (writeSync(out, buffer, 0, n) !== n) {
            throw new Error("Incomplete transcript write");
          }
        }

        validateLine(tail);
        files++;
      } finally {
        closeSync(out);
      }
    } finally {
      closeSync(fd);
    }
  }

  return files;
}

function validateLine(bytes: Buffer) {
  if (!bytes.length) {
    return;
  }

  try {
    JSON.parse(bytes.toString("utf8"));
  } catch {
    throw new Error("Incomplete transcript record; retry after the writer finishes");
  }
}

export async function portableSources(home: string, target: string, env: NodeJS.ProcessEnv = {}) {
  for (const [name, path] of [
    ["CODEX_HOME", ".codex"],
    ["CLAUDE_CONFIG_DIR", ".claude"],
    ["XDG_DATA_HOME", ".local/share"],
  ] as const) {
    const override = env[name];

    if (override && (!isAbsolute(override) || relative(join(home, path), override) !== "")) {
      throw new Error(`Portable sources require the default ${name} location`);
    }
  }

  mkdirSync(target, { mode: 0o700 });
  const db = ".local/share/opencode/opencode.db";

  for (const path of [".local", ".local/share", ".local/share/opencode", ".claude", ".codex"]) {
    directory(join(home, path));
  }

  const messages = openCode(join(home, db), join(target, db));
  const copy = (path: string) => jsonLines(join(home, path), join(target, path));
  const claude = copy(".claude/projects");
  const codex = copy(".codex/sessions") + copy(".codex/archived_sessions");
  const root = join(home, ".codex");
  const files = readdirSync(root, { withFileTypes: true });
  const histories = [];
  const states = [];

  for (const entry of files) {
    if (!/^(thread_history|state)_\d+\.sqlite$/.test(entry.name)) {
      continue;
    }

    if (!entry.isFile()) {
      throw new Error("Invalid Codex database path");
    }

    const source = join(root, entry.name);

    if (entry.name.startsWith("state_")) {
      states.push(source);
      continue;
    }

    const output = join(target, ".codex", entry.name);
    mkdirSync(dirname(output), { recursive: true });
    await snapshotHistory(source, output);
    histories.push(output);
  }

  const projects = histories.length
    ? snapshotProjects(histories, states, join(target, ".codex", "thread_projects.sqlite"))
    : { unavailable: 0, unmapped: 0 };

  if (!claude || (!codex && !histories.length)) {
    throw new Error("Missing transcript sources");
  }

  return { messages, claude, codex, histories: histories.length, ...projects };
}

if (import.meta.main) {
  const target = process.argv[2];

  if (!target) {
    throw new Error("Supply a new private staging directory");
  }

  console.log(JSON.stringify(await portableSources(homedir(), target, process.env)));
}
