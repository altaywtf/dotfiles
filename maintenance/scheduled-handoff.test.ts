import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "vite-plus/test";

test("installed launchd and systemd jobs retry a failed native download without checkout dependencies", (t) => {
  const home = realpathSync(mkdtempSync(join(tmpdir(), "scheduled home ")));
  t.onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const repo = join(home, "old checkout");
  const runner = join(repo, "maintenance/run.ts");
  const node = join(home, ".local/share/mise/installs/node/latest/bin/node");
  const topgrade = join(home, ".local/share/mise/shims/topgrade");
  const marker = join(repo, "bootstrap/native/active");

  for (const file of [runner, node, topgrade, marker]) {
    mkdirSync(dirname(file), { recursive: true });
  }

  symlinkSync(process.execPath, node);
  copyFileSync(join(import.meta.dirname, "run.ts"), runner);
  copyFileSync(join(import.meta.dirname, "../package.json"), join(repo, "package.json"));
  writeFileSync(marker, "");
  writeFileSync(
    join(repo, "dotfiles"),
    `#!/bin/sh
set -eu
printf '%s\\n' launcher "$PWD" "$@" >> "$HOME/trace"
if [ ! -f "$HOME/archive" ]; then exit 42; fi
shift 2
exec "$@"
`,
    { mode: 0o755 },
  );
  writeFileSync(topgrade, `#!/bin/sh\nprintf '%s\\n' topgrade "$PWD" "$@" >> "$HOME/trace"\n`, {
    mode: 0o755,
  });

  const flags = [
    "--config",
    join(home, ".config/topgrade.toml"),
    "--no-tmux",
    "--no-ask-retry",
    "--no-self-update",
    "--notify-end",
    "on_failure",
    "--yes",
  ];

  const args = ["software-update", "--", topgrade, ...flags];
  const expected: Array<string> = [];

  function slot(status: number) {
    const result = spawnSync(node, [runner, ...args], {
      cwd: home,
      env: { HOME: home, PATH: "/usr/bin:/bin" },
      encoding: "utf8",
      timeout: 5000,
    });

    assert.ifError(result.error);
    assert.equal(result.status, status, result.stderr);
    expected.push("launcher", home, ...args);

    if (status === 0) {
      expected.push("topgrade", home, ...flags);
    }

    assert.equal(readFileSync(join(home, "trace"), "utf8"), `${expected.join("\n")}\n`);
    assert.equal(existsSync(join(repo, "node_modules")), false);
  }

  slot(42);
  writeFileSync(join(home, "archive"), "");
  slot(0);
  slot(0);
});
