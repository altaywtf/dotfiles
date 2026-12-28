import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "vite-plus/test";

test("cached Topgrade commands run the updated launcher without checkout packages", (t) => {
  const home = realpathSync(mkdtempSync(join(tmpdir(), "old tasks ")));
  t.onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const repo = join(home, "checkout");
  mkdirSync(join(repo, "bootstrap/native"), { recursive: true });
  mkdirSync(join(repo, "maintenance"));
  copyFileSync(
    join(import.meta.dirname, "installed-task.ts"),
    join(repo, "maintenance/installed-task.ts"),
  );
  writeFileSync(join(repo, "bootstrap/native/active"), "");
  writeFileSync(join(repo, "dotfiles"), `#!/bin/sh\nprintf '%s\\n' "$@"\nexit 37\n`, {
    mode: 0o755,
  });

  for (const [task, ...args] of [
    ["transcripts", "--history", "--scheduled"],
    ["transcripts", "--scheduled"],
    ["hygiene", "--apply", "--scheduled"],
    ["converge"],
  ]) {
    const file = join(repo, `maintenance/${task}.ts`);
    copyFileSync(join(import.meta.dirname, `${task}.ts`), file);

    const result = spawnSync(process.execPath, [file, ...args], {
      cwd: home,
      env: { HOME: home, PATH: "/usr/bin:/bin" },
      encoding: "utf8",
      timeout: 5000,
    });

    assert.equal(result.status, 37, result.stderr);
    assert.equal(result.stdout, [task, ...args, ""].join("\n"));
  }
});
