import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { snapshotHistory } from "./transcript-history.ts";
import { hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "vite-plus/test";

const recall = `#!${process.execPath}
const fs = require("node:fs");
const [command, target] = process.argv.slice(2);
fs.appendFileSync(process.env.HOME + "/calls", command + "\\n");
if (command === "index" && process.env.INDEX === "bad") process.exit(1);
if (command === "export") {
  fs.mkdirSync(target, { recursive: true });
  const next = fs.readdirSync(target).length + 1;
  fs.writeFileSync(target + "/recall-" + String(next).padStart(6, "0") + ".jsonl", "archive");
}
if (command === "verify") {
  if (process.env.VERIFY === "bad") process.exit(5);
  const message = process.env.VERIFY === "empty" ? 0 : 10;
  console.log(JSON.stringify({ v: 1, counts: { source: 1, session: 4, message } }));
}
`;

test("a snapshot indexes, exports and verifies, and a failure releases the lock", (t) => {
  const home = mkdtempSync(join(tmpdir(), "transcript-test."));
  t.onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const directory = join(home, ".local/state/dotfiles/transcripts");
  const calls = join(home, "calls");
  writeFileSync(join(home, "recall"), recall, { mode: 0o700 });

  const run = (env: Record<string, string> = {}, ...args: Array<string>) => {
    rmSync(calls, { force: true });

    return spawnSync(process.execPath, [join(import.meta.dirname, "transcripts.ts"), ...args], {
      env: { HOME: home, PATH: home, ...env },
      encoding: "utf8",
    });
  };

  mkdirSync(directory, { recursive: true });
  assert.equal(run({}, "--scheduled").status, 0);
  assert.equal(existsSync(calls), false);

  writeFileSync(join(directory, "enabled"), "");
  const first = run({}, "--scheduled");
  assert.equal(first.status, 0, first.stderr);
  assert.match(first.stdout, /4 conversations and 10 messages/);
  assert.equal(readFileSync(calls, "utf8"), "index\nexport\nverify\n");
  assert.equal(existsSync(join(directory, "recall/recall-000001.jsonl")), true);

  assert.equal(run({}, "--scheduled").status, 0);
  assert.equal(existsSync(calls), false);

  assert.notEqual(run({ INDEX: "bad" }).status, 0);
  assert.equal(readFileSync(calls, "utf8"), "index\n");
  assert.notEqual(run({ VERIFY: "bad" }).status, 0);
  assert.notEqual(run({ VERIFY: "empty" }).status, 0);
  assert.equal(existsSync(join(directory, "lock")), false);
});

test("scheduled retries back up today's archive without indexing or uploading twice", (t) => {
  const home = mkdtempSync(join(tmpdir(), "transcript-upload."));
  t.onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const directory = join(home, ".local/state/dotfiles/transcripts");
  const config = join(home, ".config/fnox");
  const archives = join(directory, "recall");
  const attempts = join(home, "attempts");
  mkdirSync(archives, { recursive: true });
  mkdirSync(config, { recursive: true });
  writeFileSync(join(directory, "enabled"), "");
  writeFileSync(join(archives, "recall-000001.jsonl"), "archive");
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

  const args = ["-c", path, "exec", "--", "restic", "backup", "--tag", "transcripts", archives];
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

test("health flags another host's fresh snapshot, stale history and an uncovered archive", (t) => {
  const home = mkdtempSync(join(tmpdir(), "transcript-health."));
  t.onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const directory = join(home, ".local/state/dotfiles/transcripts");
  const archives = join(directory, "recall");
  mkdirSync(archives, { recursive: true });
  mkdirSync(join(home, ".config/fnox"), { recursive: true });
  writeFileSync(join(home, ".config/fnox/transcripts.toml"), "");

  for (const file of [
    "enabled",
    "codex-history",
    "recall/recall-000001.jsonl",
    "recall/recall-000002.jsonl",
    "recall/recall-000003.jsonl",
  ]) {
    writeFileSync(join(directory, file), "");
  }

  writeFileSync(join(home, "recall"), recall, { mode: 0o700 });
  writeFileSync(
    join(home, "fnox"),
    `#!${process.execPath}
console.log(process.env.SNAPSHOTS);
`,
    { mode: 0o700 },
  );
  const base = { short_id: "abc", hostname: hostname(), paths: [archives], time: new Date() };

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
  assert.match(result.stderr, /older archive has more/);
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
