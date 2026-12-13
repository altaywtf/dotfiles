import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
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
