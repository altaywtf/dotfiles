import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "vite-plus/test";

test("mise preserves enrollment and doctor arguments, stdout and exit status", (t) => {
  const home = realpathSync(mkdtempSync(join(tmpdir(), "consumer tasks ")));
  t.onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const repo = join(home, "checkout");

  for (const dir of ["bin", "agents", "maintenance"]) {
    mkdirSync(join(repo, dir), { recursive: true });
  }

  copyFileSync(join(import.meta.dirname, "../mise.toml"), join(repo, "mise.toml"));
  symlinkSync(process.execPath, join(repo, "bin/node"));

  for (const [file, command] of [
    ["maintenance/schedule.ts", ["schedule"]],
    ["agents/doctor.ts", ["agents", "doctor"]],
    ["dotfiles", []],
  ] as const) {
    writeFileSync(
      join(repo, file),
      `#!/usr/bin/env node
console.log(JSON.stringify([...${JSON.stringify(command)}, ...process.argv.slice(2)]));
process.exitCode = 17;
`,
      { mode: 0o755 },
    );
  }

  for (const [args, expected] of [
    [["maintenance:enable"], ["schedule", "enable"]],
    [
      ["agents:doctor", "--", "--json"],
      ["agents", "doctor", "--json"],
    ],
  ] as const) {
    const result = spawnSync("mise", ["run", ...args], {
      cwd: repo,
      encoding: "utf8",
      timeout: 10_000,
      env: {
        HOME: home,
        PATH: `${repo}/bin:${process.env.PATH}`,
        MISE_OFFLINE: "1",
        MISE_TRUSTED_CONFIG_PATHS: repo,
      },
    });

    assert.equal(result.status, 17, result.stderr);
    assert.equal(result.stdout, `${JSON.stringify(expected)}\n`, result.stderr);
  }
});
