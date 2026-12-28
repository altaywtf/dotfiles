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

const jobs = process.platform === "darwin" ? ["user", "daemon"] : ["user"];

test.for(jobs)("installed %s jobs retry downloads without checkout packages", (kind, t) => {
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
  copyFileSync(
    join(import.meta.dirname, "topgrade-config.ts"),
    join(dirname(runner), "topgrade-config.ts"),
  );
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

  const daemon = kind === "daemon";

  const flags = [
    "--config",
    join(home, ".config/topgrade.toml"),
    ...(daemon
      ? ["--only", "brew_formula", "brew_cask", "github_cli_extensions", "custom_commands"]
      : []),
    "--no-tmux",
    "--no-ask-retry",
    "--no-self-update",
    "--notify-end",
    daemon ? "never" : "on_failure",
    "--yes",
  ];

  const args = ["software-update", "--", topgrade, ...flags];
  mkdirSync(join(home, ".config"));
  writeFileSync(join(home, ".config/topgrade.toml"), '[misc]\nonly = ["custom_commands"]\n');
  const current = [...flags];
  const brew = process.platform === "darwin" ? ["brew_formula", "brew_cask"] : [];

  if (daemon) {
    current.splice(current.indexOf("--no-self-update"), 1);
  } else {
    current.splice(4, 1, "--only", ...brew, "github_cli_extensions", "custom_commands");
  }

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
    expected.push("launcher", home, "software-update", "--", topgrade, ...current);

    if (status === 0) {
      expected.push("topgrade", home, ...current);
    }

    assert.equal(readFileSync(join(home, "trace"), "utf8"), `${expected.join("\n")}\n`);
    assert.equal(existsSync(join(repo, "node_modules")), false);
  }

  slot(42);
  writeFileSync(join(home, "archive"), "");
  slot(0);
  slot(0);
  writeFileSync(join(home, ".config/topgrade.toml"), "[misc]\nno_self_update = true\n");
  const launcher = join(repo, "dotfiles");
  const repair = join(repo, "maintenance/repair-topgrade.ts");
  copyFileSync(join(import.meta.dirname, "repair-topgrade.ts"), repair);
  writeFileSync(
    launcher,
    `#!/bin/sh
if [ "$1" = software-update ]; then shift 2; exec "$@"; fi
test "$1" = converge || exit 91
echo converge
`,
  );

  const run = () =>
    spawnSync(node, [runner, ...args], {
      cwd: home,
      env: { HOME: home, PATH: "/usr/bin:/bin" },
      encoding: "utf8",
      timeout: 5000,
    });

  const skipped = run();
  assert.equal(skipped.status, 1);
  assert.equal(skipped.stdout, "converge\n");
  assert.match(skipped.stderr, /still needs repair/);
  rmSync(marker);
  writeFileSync(
    join(repo, "maintenance/run-legacy.ts"),
    "export function main(args) { process.execve(args[2], args.slice(2), process.env); }",
  );
  const converge = join(repo, "maintenance/converge.ts");
  writeFileSync(converge, "process.exit(0)");
  assert.equal(run().status, 1);
  rmSync(join(home, ".config/topgrade.toml"));

  const missing = run();
  assert.equal(missing.status, 1);
  assert.match(missing.stderr, /still needs repair.*\.\/dotfiles apply/);
  assert.doesNotMatch(missing.stderr, /at readFileSync/);
  writeFileSync(converge, "process.exit(37)");
  assert.equal(run().status, 37);
  writeFileSync(
    converge,
    `import {writeFileSync} from "node:fs";
writeFileSync(process.env.HOME + "/.config/topgrade.toml", '[misc]\\nonly = ["custom_commands"]\\n');`,
  );
  assert.equal(run().status, 0);
});
