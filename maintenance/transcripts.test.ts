import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { snapshotHistory } from "./transcript-history.ts";
import { hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "vite-plus/test";

test("export follows the indexed store and releases the lock after a failed verification", (t) => {
  const home = mkdtempSync(join(tmpdir(), "transcript-test."));
  t.onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const directory = join(home, ".local/state/dotfiles/transcripts");
  writeFileSync(
    join(home, "cass"),
    `#!${process.execPath}
const fs = require("node:fs");
const [command, action, ...args] = process.argv.slice(2);
const store = "/custom/data store";
const expected = command === "index" && process.env.SCHEDULED === "1" ? "1" : undefined;
if (process.env.CASS_INCREMENTAL_AUTHORITATIVE_LEXICAL_REPAIR !== expected) process.exit(9);
if (command === "index") {
  console.log(JSON.stringify({success:true, data_dir:store, quarantined_conversations:0,
    indexing_stats:{scan_had_errors:false,incomplete_remote_sources:false}}));
} else if (action === "export") {
  if (args[args.indexOf("--data-dir")+1] !== store) process.exit(2);
  fs.writeFileSync(args[args.indexOf("--output")+1], process.env.RESULT);
} else if (action === "verify") {
  if (process.env.RESULT !== "good") process.exit(5);
  console.log(JSON.stringify({integrity_verified:true,tables:{messages:1,conversations:1}}));
}
`,
    { mode: 0o700 },
  );

  const run = (result: string, scheduled = false) =>
    spawnSync(
      process.execPath,
      [join(import.meta.dirname, "transcripts.ts"), ...(scheduled ? ["--scheduled"] : [])],
      {
        env: { HOME: home, PATH: home, RESULT: result, SCHEDULED: scheduled ? "1" : "0" },
        encoding: "utf8",
      },
    );

  mkdirSync(directory, { recursive: true });
  writeFileSync(join(directory, "enabled"), "");
  const first = run("good", true);
  assert.equal(first.status, 0, first.stderr);
  const manual = run("good");
  assert.equal(manual.status, 0, manual.stderr);
  assert.notEqual(run("bad").status, 0);
  assert.equal(existsSync(join(directory, "lock")), false);
  assert.equal(readFileSync(join(directory, "latest.jsonl"), "utf8"), "good");
});

test("scheduled retries back up today's snapshot without scanning or uploading twice", (t) => {
  const home = mkdtempSync(join(tmpdir(), "transcript-upload."));
  t.onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const directory = join(home, ".local/state/dotfiles/transcripts");
  const config = join(home, ".config/fnox");
  const latest = join(directory, "latest.jsonl");
  const attempts = join(home, "attempts");
  mkdirSync(directory, { recursive: true });
  mkdirSync(config, { recursive: true });
  writeFileSync(join(directory, "enabled"), "");
  writeFileSync(latest, "snapshot");
  writeFileSync(
    join(home, "fnox"),
    `#!${process.execPath}
const fs = require("node:fs");
fs.appendFileSync(process.env.HOME + "/attempts", JSON.stringify(process.argv.slice(2))+"\\n");
process.exit(Number(process.env.STATUS));
`,
    { mode: 0o700 },
  );

  const run = (status: number) =>
    spawnSync(process.execPath, [join(import.meta.dirname, "transcripts.ts"), "--scheduled"], {
      env: { HOME: home, PATH: home, STATUS: String(status) },
      encoding: "utf8",
    });

  assert.equal(run(0).status, 0);
  assert.equal(existsSync(attempts), false);

  const path = join(config, "transcripts.toml");
  writeFileSync(path, "");
  assert.notEqual(run(1).status, 0);
  assert.equal(run(0).status, 0);
  assert.equal(run(0).status, 0);

  const args = ["-c", path, "exec", "--", "restic", "backup", "--tag", "transcripts", latest];
  assert.equal(readFileSync(attempts, "utf8"), (JSON.stringify(args) + "\n").repeat(2));
});

test("history snapshot includes committed WAL rows and rejects an empty database", async (t) => {
  const home = mkdtempSync(join(tmpdir(), "history."));
  t.onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const source = join(home, "source.sqlite");
  const target = join(home, "backup.sqlite");
  const writer = new DatabaseSync(source);

  try {
    writer.exec("PRAGMA journal_mode=WAL; CREATE TABLE thread_items(thread_id TEXT)");
    await assert.rejects(snapshotHistory(source, target), /empty Codex/);
    writer.exec(
      "INSERT INTO thread_items VALUES ('committed'); BEGIN; INSERT INTO thread_items VALUES ('pending')",
    );
    await snapshotHistory(source, target);
    const copy = new DatabaseSync(target, { readOnly: true });

    try {
      assert.deepEqual(
        copy
          .prepare("SELECT thread_id FROM thread_items")
          .all()
          .map((row) => row.thread_id),
        ["committed"],
      );
    } finally {
      copy.close();
    }
  } finally {
    writer.close();
  }
});

test("health flags another host's fresh snapshot, stale history and count drops", (t) => {
  const home = mkdtempSync(join(tmpdir(), "transcript-health."));
  t.onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const directory = join(home, ".local/state/dotfiles/transcripts");
  const latest = join(directory, "latest.jsonl");
  mkdirSync(directory, { recursive: true });
  mkdirSync(join(home, ".config/fnox"), { recursive: true });
  writeFileSync(join(home, ".config/fnox/transcripts.toml"), "");

  for (const file of ["enabled", "codex-history", "latest.jsonl", "previous.jsonl"]) {
    writeFileSync(join(directory, file), "");
  }

  writeFileSync(
    join(home, "cass"),
    `#!${process.execPath}
console.log(JSON.stringify({integrity_verified:true,tables:{messages:10,conversations:process.argv.at(-1).endsWith("previous.jsonl") ? 5 : 4}}));
`,
    { mode: 0o700 },
  );
  writeFileSync(
    join(home, "fnox"),
    `#!${process.execPath}
console.log(process.env.SNAPSHOTS);
`,
    { mode: 0o700 },
  );
  const base = { short_id: "abc", hostname: hostname(), paths: [latest], time: new Date() };

  const snapshots = [
    { ...base, hostname: "other", tags: ["transcripts"] },
    { ...base, time: new Date(0), tags: ["codex-history"] },
  ];

  const result = spawnSync(
    process.execPath,
    [join(import.meta.dirname, "transcripts.ts"), "--health"],
    {
      env: { HOME: home, PATH: home, SNAPSHOTS: JSON.stringify(snapshots) },
      encoding: "utf8",
    },
  );

  assert.equal(result.status, 1);
  assert.match(result.stderr, /transcripts missing or stale/);
  assert.match(result.stderr, /codex-history missing or stale/);
  assert.match(result.stderr, /archive counts dropped/);
});

test("a clean history restore identifies projects and subagents without the original state", (t) => {
  const home = mkdtempSync(join(tmpdir(), "history-restore."));
  t.onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const root = join(home, ".codex");
  const archive = join(home, "restore");
  const directory = join(home, ".local/state/dotfiles/transcripts");
  mkdirSync(root);
  mkdirSync(archive);
  mkdirSync(directory, { recursive: true });
  mkdirSync(join(home, ".config/fnox"), { recursive: true });
  writeFileSync(join(home, ".config/fnox/transcripts.toml"), "");
  writeFileSync(join(directory, "codex-history"), "");
  writeFileSync(
    join(home, "fnox"),
    `#!${process.execPath}
const fs = require("node:fs");
const path = require("node:path");
const args = process.argv.slice(2);
if (!args.includes("codex-history")) process.exit(1);
for (const file of args.slice(args.indexOf("codex-history") + 1)) {
  fs.copyFileSync(file, path.join(process.env.HOME, "restore", path.basename(file)));
}
`,
    { mode: 0o700 },
  );
  const history = new DatabaseSync(join(root, "thread_history_1.sqlite"));
  history.exec(`CREATE TABLE thread_items(thread_id TEXT);
    INSERT INTO thread_items VALUES ('a'),('a'),('b'),('child'),('lost'),('conflict')`);
  history.close();
  const state = new DatabaseSync(join(root, "state_5.sqlite"));
  state.exec(`PRAGMA journal_mode=WAL;
    CREATE TABLE threads(id TEXT, cwd TEXT, source TEXT, title TEXT);
    INSERT INTO threads VALUES ('a','/one','cli','private'),('b','/two','vscode','private'),
      ('child','/two','{"subagent":{"other":"private"}}','private'),
      ('conflict','/one','cli','private'),('unrelated','/other','cli','private')`);
  writeFileSync(join(root, "state_3.sqlite"), "unreadable");
  const older = new DatabaseSync(join(root, "state_4.sqlite"));
  older.exec(`CREATE TABLE threads(id TEXT, cwd TEXT, source TEXT);
    INSERT INTO threads VALUES ('conflict','/two','cli')`);
  older.close();

  const result = spawnSync(
    process.execPath,
    [join(import.meta.dirname, "transcripts.ts"), "--history"],
    {
      env: { HOME: home, PATH: home },
      encoding: "utf8",
    },
  );

  state.close();
  rmSync(root, { recursive: true });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /2 unmapped threads, 1 unreadable/);
  const restored = new DatabaseSync(join(archive, "thread_history_1.sqlite"), { readOnly: true });

  try {
    assert.equal(restored.prepare("PRAGMA quick_check").get()?.quick_check, "ok");
    restored.prepare("ATTACH DATABASE ? AS projects").run(join(archive, "thread_projects.sqlite"));
    assert.deepEqual(
      restored
        .prepare(`SELECT DISTINCT t.thread_id,p.cwd,p.source FROM thread_items t
        LEFT JOIN projects.threads p ON p.id=t.thread_id ORDER BY t.thread_id`)
        .all()
        .map((row) => Object.values(row)),
      [
        ["a", "/one", "cli"],
        ["b", "/two", "vscode"],
        ["child", "/two", "subagent"],
        ["conflict", null, null],
        ["lost", null, null],
      ],
    );
    assert.equal(restored.prepare("SELECT count(*) AS n FROM projects.threads").get()?.n, 5);
    assert.equal(readFileSync(join(archive, "thread_projects.sqlite")).includes("private"), false);
  } finally {
    restored.close();
  }
});
