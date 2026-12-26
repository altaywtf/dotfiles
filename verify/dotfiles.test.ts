#!/usr/bin/env node

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  cpSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test } from "vite-plus/test";

import { Schema } from "effect";

const repoRoot = resolve(import.meta.dirname, "..");
const PackageManifest = Schema.fromJsonString(Schema.Struct({ packageManager: Schema.String }));

test("operator command validates arguments before delegation and preserves quoted paths", (t) => {
  const fixture = realpathSync(mkdtempSync(join(tmpdir(), "dotfiles-command-")));
  t.onTestFinished(() => rmSync(fixture, { recursive: true, force: true }));
  const home = join(fixture, "home");
  const repo = join(fixture, "repo");
  const log = join(fixture, "commands");
  const marker = join(home, ".config/dotfiles/profile");
  mkdirSync(join(home, ".config/dotfiles"), { recursive: true });
  mkdirSync(join(repo, "bootstrap"), { recursive: true });
  mkdirSync(join(repo, "verify"));

  for (const file of [
    "bootstrap/install.ts",
    "bootstrap/apply-dotfiles.ts",
    "verify/bootstrap.ts",
  ]) {
    writeFileSync(
      join(repo, file),
      `#!/bin/sh
printf '%s\\n' '${file}' "$@" >> "$DOTFILES_TEST_LOG"
exit "$DOTFILES_TEST_EXIT"
`,
      { mode: 0o700 },
    );
  }

  const run = (args: Array<string>, status = 0, exit = 0) => {
    writeFileSync(log, "");

    const result = spawnSync(join(repoRoot, "dotfiles"), args, {
      cwd: fixture,
      encoding: "utf8",
      env: {
        ...process.env,
        DOTFILES_OPERATOR_REPO_ROOT: repo,
        DOTFILES_TEST_EXIT: String(exit),
        DOTFILES_TEST_LOG: log,
        HOME: home,
      },
    });

    assert.equal(result.status, status, `${args.join(" ")}: ${result.stderr}`);
    const calls = readFileSync(log, "utf8").split("\n").slice(0, -1);

    if (status === 0) {
      assert.match(result.stderr, /Homebrew packages, identities, secrets, or host-wide settings/);
    } else if (!exit) {
      assert.deepEqual(calls, [], args.join(" "));
    }

    return { ...result, calls };
  };

  for (const args of [
    ["unknown"],
    ["base personal"],
    ["--personal"],
    ["--switch-profile"],
    ["agent", "--personal"],
    ["base", "--managed"],
    ["devbox", "--managed", "--personal"],
    ["--managed"],
    ["developer"],
    ["personal-devbox"],
    ["personal-workstation"],
    ["devbox", "--personal", "--personal"],
  ]) {
    run(["apply", ...args], 2);
  }

  const unsupported =
    process.platform === "linux"
      ? [["workstation"], ["workstation", "--personal"]]
      : [["agent"], ["devbox", "--managed"]];

  for (const args of unsupported) {
    assert.match(run(["diff", ...args], 2).stderr, /requires/);
    assert.match(run(["apply", ...args], 2).stderr, /requires/);
  }

  run(["unknown", "base"], 2);
  const install = "bootstrap/install.ts";
  assert.deepEqual(run(["apply"]).calls, [install]);
  const preview = run(["diff", "devbox", "--personal"]);
  assert.match(preview.stdout, /Per-user convergence steps for devbox personal:/);
  assert.deepEqual(preview.calls, [
    install,
    "--print-steps",
    "--profile",
    "devbox personal",
    "bootstrap/apply-dotfiles.ts",
    "--profile",
    "devbox personal",
    "--dry-run",
    "--verbose",
  ]);
  assert.deepEqual(run(["check", "devbox", "--personal"]).calls, [
    "verify/bootstrap.ts",
    "--profile",
    "devbox personal",
  ]);

  if (process.platform === "linux") {
    assert.deepEqual(run(["check", "devbox", "--managed"]).calls, [
      "verify/bootstrap.ts",
      "--profile",
      "devbox managed",
    ]);
  }

  writeFileSync(marker, "devbox personal\n", { mode: 0o600 });
  assert.deepEqual(run(["apply"]).calls, [install]);
  chmodSync(marker, 0o666);
  run(["apply"], 3);
  rmSync(marker);

  const agentSource = join(fixture, "rules here");
  mkdirSync(agentSource);
  assert.deepEqual(run(["apply", "devbox", "--agent-source", "rules here"]).calls, [
    install,
    "--profile",
    "devbox",
    "--agent-source",
    agentSource,
  ]);
  assert.deepEqual(run(["apply", "base", "--agent-source", "~/rules"]).calls, [
    install,
    "--profile",
    "base",
    "--agent-source",
    join(home, "rules"),
  ]);
  run(["diff", "workstation", "--switch-profile"], 2);
  run(["diff", "workstation", "--agent-source", agentSource], 2);
  run(["apply", "workstation", "--agent-source"], 2);
  run(["apply", "devbox", "--switch-profile", "--agent-source", agentSource], 2);
  const failed = run(["apply", "devbox", "--personal", "--switch-profile"], 29, 29);
  assert.deepEqual(failed.calls, [install, "--profile", "devbox personal", "--switch-profile"]);
  assert.match(failed.stderr, /bootstrap\/install\.ts failed/);
  assert.match(failed.stderr, /rerun \.\/dotfiles apply devbox --personal --switch-profile/);
});

test("fresh checkout launcher prepares dependencies without applying a profile", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-prepare-"));

  try {
    cpSync(join(repoRoot, "dotfiles"), join(root, "dotfiles"));
    const nodeVersion = "24.99.1";
    writeFileSync(join(root, ".node-version"), `${nodeVersion}\n`);
    cpSync(join(repoRoot, "package.json"), join(root, "package.json"));

    const pnpmVersion = Schema.decodeSync(PackageManifest)(
      readFileSync(join(root, "package.json"), "utf8"),
    ).packageManager.replace(/^pnpm@/, "");

    const bin = join(root, "bin");
    mkdirSync(bin);
    const log = join(root, "commands");
    writeFileSync(
      join(bin, "mise"),
      '#!/bin/sh\nprintf "%s\\n" "$*" >> "$TEST_LOG"\nexit "${TEST_EXIT:-0}"\n',
      { mode: 0o755 },
    );
    const env = { ...process.env, PATH: `${bin}:/usr/bin:/bin`, TEST_LOG: log };

    const launch = (command: string, exit?: string) =>
      spawnSync("/bin/sh", [join(root, "dotfiles"), command], {
        env: exit === undefined ? env : { ...env, TEST_EXIT: exit },
        encoding: "utf8",
      });

    const help = launch("--help");
    assert.equal(help.status, 0, help.stderr);
    assert.deepEqual(readdirSync(root).sort(), [
      ".node-version",
      "bin",
      "dotfiles",
      "package.json",
    ]);
    const prepared = launch("prepare");
    assert.equal(prepared.status, 0, prepared.stderr);
    assert.equal(
      readFileSync(log, "utf8"),
      `--no-config x node@${nodeVersion} pnpm@${pnpmVersion} -- pnpm --dir ${root} install --frozen-lockfile\n`,
    );
    const failed = launch("prepare", "23");
    assert.equal(failed.status, 23);
    writeFileSync(log, "");
    const maintained = launch("maintain");
    assert.equal(maintained.status, 0, maintained.stderr);
    assert.equal(
      readFileSync(log, "utf8"),
      `--no-config x node@${nodeVersion} pnpm@${pnpmVersion} -- pnpm --dir ${root} install --frozen-lockfile\n` +
        `--no-config x node@${nodeVersion} -- node ${root}/bootstrap/install.ts --maintenance\n`,
    );
    writeFileSync(log, "");
    const failedMaintenance = launch("maintain", "23");
    assert.equal(failedMaintenance.status, 23);
    assert.doesNotMatch(readFileSync(log, "utf8"), /install.ts/);
    writeFileSync(join(root, "package.json"), "{}\n");
    writeFileSync(log, "");
    const unpinned = launch("prepare");
    assert.equal(unpinned.status, 1);
    assert.match(unpinned.stderr, /no pnpm packageManager pin/);
    assert.equal(readFileSync(log, "utf8"), "");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
