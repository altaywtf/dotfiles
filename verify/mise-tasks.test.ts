import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { delimiter, join, resolve } from "node:path";
import { test } from "vite-plus/test";

import { auditCommand, runAudit } from "../audit/run.ts";
import { Schema } from "effect";

const repoRoot = resolve(import.meta.dirname, "..");

const TaskListing = Schema.fromJsonString(
  Schema.Array(
    Schema.Struct({
      name: Schema.String,
      depends: Schema.Array(Schema.String),
      source: Schema.String,
    }),
  ),
);

const CurrentTools = Schema.fromJsonString(
  Schema.Record(
    Schema.String,
    Schema.Array(Schema.Struct({ requested_version: Schema.optionalKey(Schema.String) })),
  ),
);

const PackageManifest = Schema.fromJsonString(Schema.Struct({ packageManager: Schema.String }));

function globalMiseConfigPath(env: NodeJS.ProcessEnv): string {
  return (
    env.MISE_GLOBAL_CONFIG_FILE ||
    resolve(env.XDG_CONFIG_HOME || join(homedir(), ".config"), "mise/config.toml")
  );
}

function globalMiseConfigDirectory(env: NodeJS.ProcessEnv): string {
  return env.MISE_CONFIG_DIR || resolve(env.XDG_CONFIG_HOME || join(homedir(), ".config"), "mise");
}

const globalMiseConfig = globalMiseConfigPath(process.env);
const globalMiseConfigDir = globalMiseConfigDirectory(process.env);

const miseEnv = {
  ...process.env,
  MISE_IGNORED_CONFIG_PATHS: [
    process.env.MISE_IGNORED_CONFIG_PATHS,
    globalMiseConfig,
    globalMiseConfigDir,
  ]
    .filter(Boolean)
    .join(delimiter),
  MISE_TRUSTED_CONFIG_PATHS: [process.env.MISE_TRUSTED_CONFIG_PATHS, repoRoot]
    .filter(Boolean)
    .join(delimiter),
  MISE_TASK_RUN_AUTO_INSTALL: "false",
};

function run(command: string, args: Array<string>, env: NodeJS.ProcessEnv = {}) {
  const configDir = mkdtempSync(join(tmpdir(), "dotfiles-mise-config-"));

  try {
    return spawnSync(command, args, {
      cwd: repoRoot,
      encoding: "utf8",
      env: { ...miseEnv, MISE_CONFIG_DIR: configDir, ...env },
    });
  } finally {
    rmSync(configDir, { force: true, recursive: true });
  }
}

test("mise exposes one validated task graph", () => {
  const validation = run("mise", ["tasks", "validate", "--errors-only"]);
  assert.equal(validation.status, 0, validation.stderr);

  const listing = run("mise", ["tasks", "--hidden", "--json"]);
  assert.equal(listing.status, 0, listing.stderr);
  const tasks = Schema.decodeSync(TaskListing)(listing.stdout);
  assert.ok(tasks.every((task) => task.source === resolve(repoRoot, "mise.toml")));
});

test("tasks resolve the repository Node and pnpm pins without a global config", () => {
  const listing = run("mise", ["ls", "--current", "--json"]);
  assert.equal(listing.status, 0, listing.stderr);
  const current = Schema.decodeSync(CurrentTools)(listing.stdout);

  const packageManager = Schema.decodeSync(PackageManifest)(
    readFileSync(resolve(repoRoot, "package.json"), "utf8"),
  ).packageManager;

  assert.equal(
    current.node?.[0]?.requested_version,
    readFileSync(resolve(repoRoot, ".node-version"), "utf8").trim(),
  );
  assert.equal(`pnpm@${current.pnpm?.[0]?.requested_version}`, packageManager);
});

test("task arguments fail before live commands run", () => {
  const audit = run("mise", ["run", "audit", "unknown"]);
  assert.notEqual(audit.status, 0);
  assert.match(audit.stderr, /Invalid choice.*unknown/s);
  assert.notEqual(run("mise", ["run", "verify:bootstrap", "unknown"]).status, 0);
});

test("audit routing is explicit and preserves failures", () => {
  assert.equal(auditCommand("repo", "json")[0], process.execPath);
  assert.match(auditCommand("repo", "json")[1][0], /audit\/repo\.ts$/);
  assert.deepEqual(auditCommand("repo", "json")[1].slice(1), ["--skip-mscp", "--json"]);
  assert.deepEqual(auditCommand("mscp", "text")[1].slice(1), []);
  assert.match(auditCommand("host", "text")[1][0], /audit\/host\.ts$/);
  assert.equal(auditCommand("workstation", "text")[0], process.execPath);
  assert.match(auditCommand("workstation", "text")[1][0], /audit\/workstation\.ts$/);
  assert.equal(auditCommand("devbox", "text")[0], process.execPath);
  assert.match(auditCommand("devbox", "json")[1][0], /audit\/devbox\.ts$/);
  assert.equal(
    runAudit("host", "text", () => ({ status: 29 })),
    29,
  );
});
