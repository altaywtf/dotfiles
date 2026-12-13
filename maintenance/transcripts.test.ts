import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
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

  const run = (result: string) =>
    spawnSync(process.execPath, [join(import.meta.dirname, "transcripts.ts")], {
      env: { HOME: home, PATH: home, RESULT: result },
      encoding: "utf8",
    });

  const first = run("good");
  assert.equal(first.status, 0, first.stderr);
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
