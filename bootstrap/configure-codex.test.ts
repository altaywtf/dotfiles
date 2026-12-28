#!/usr/bin/env node

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test, type TestContext } from "vite-plus/test";
import { codexProjectRoots } from "./configure-codex.ts";

const native = process.env.DOTFILES_TEST_NATIVE === "1";

const script = resolve(
  import.meta.dirname,
  native ? "native/target/release/dotfiles" : "configure-codex.ts",
);

const codexInstalled = spawnSync("codex", ["--version"], { stdio: "ignore" }).status === 0;

function codexConfig(t: TestContext, contents = "") {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "dotfiles-codex-config-")));
  t.onTestFinished(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, ".codex");
  const config = join(home, "config.toml");
  mkdirSync(home);
  writeFileSync(config, contents);

  const run = () =>
    spawnSync(script, native ? ["configure-codex"] : [], {
      encoding: "utf8",
      env: { ...process.env, CODEX_HOME: home, HOME: root, CODEX_CONFIG_PATH: undefined },
    });

  const apply = () => {
    const result = run();
    assert.equal(result.status, 0, result.stderr);

    return readFileSync(config, "utf8");
  };

  return { root, home, config, run, apply };
}

function assertDefaults(contents: string): void {
  const root = contents.split(/^\[/m)[0];
  const features = contents.split(/^\[features\][ \t]*$/m)[1]?.split(/^\[/m)[0];
  assert.ok(features, "native config writer must create the features table");
  assert.match(root, /^model = "gpt-6\.3-astra"$/m);
  assert.match(root, /^model_reasoning_effort = "medium"$/m);
  assert.doesNotMatch(root, /^forced_login_method\s*=/m);
  assert.match(root, /^approval_policy = "on-request"$/m);
  assert.match(root, /^approvals_reviewer = "auto_review"$/m);
  assert.match(root, /^default_permissions = ":workspace"$/m);
  assert.doesNotMatch(root, /^sandbox_mode\s*=/m);

  for (const [table, line] of [
    ["analytics", "enabled = false"],
    ["feedback", "enabled = false"],
    ["otel", 'metrics_exporter = "none"'],
    ["shell_environment_policy", 'inherit = "core"'],
  ]) {
    const section = contents.split(new RegExp(`^\\[${table}\\][ \\t]*$`, "m"))[1]?.split(/^\[/m)[0];
    assert.ok(section?.split("\n").includes(line), `${table} must contain ${line}`);
  }

  assert.match(features, /^goals = true$/m);
  assert.match(features, /^memories = false$/m);
  assert.doesNotMatch(root, /^service_tier\s*=/m);
  assert.doesNotMatch(features, /^fast_mode\s*=/m);
  assert.match(contents, /^\[features\.context_management\]$/m);
  assert.match(
    contents.split(/^\[features\.context_management\][ \t]*$/m)[1].split(/^\[/m)[0],
    /^experimental_mode = true$/m,
  );
  const multiAgent = contents.split(/^\[features\.multi_agent_v2\][ \t]*$/m)[1]?.split(/^\[/m)[0];
  assert.ok(multiAgent, "native config writer must create the multi_agent_v2 table");
  assert.match(multiAgent, /^min_wait_timeout_ms = 120000$/m);
  assert.match(multiAgent, /^default_wait_timeout_ms = 120000$/m);
}

test(
  "installed Codex replaces full access with auto review, preserves unrelated config, and is idempotent",
  { skip: !codexInstalled },
  (t) => {
    const { config, apply } = codexConfig(
      t,
      'forced_login_method = "chatgpt"\nservice_tier = "default"\n# keep this comment\napproval_policy = "never"\napprovals_reviewer = "user"\ndefault_permissions = ":danger-full-access"\nsandbox_mode = "danger-full-access"\n\n[features]\nfast_mode = false\n\n[mcp_servers.fixture]\ncommand = "example"\n',
    );

    chmodSync(config, 0o644);

    const contents = apply();
    assert.ok(contents.includes("# keep this comment"));
    assert.ok(contents.includes('[mcp_servers.fixture]\ncommand = "example"'));
    assertDefaults(contents);
    assert.equal(statSync(config).mode & 0o777, 0o600);

    assert.equal(apply(), contents);
  },
);

test("installed Codex does not overwrite malformed input", { skip: !codexInstalled }, (t) => {
  const { run, config } = codexConfig(t, "model = [\n");
  const result = run();
  assert.notEqual(result.status, 0);
  assert.equal(readFileSync(config, "utf8"), "model = [\n");
});

test(
  "installed Codex clears Fast mode and reconciles project and worktree trust",
  { skip: !codexInstalled },
  (t) => {
    const { root, home, config, apply } = codexConfig(t);
    const repo = join(root, "projects/owner/repo");
    const worktree = join(home, "worktrees/lane");
    mkdirSync(join(repo, ".git"), { recursive: true });
    mkdirSync(worktree, { recursive: true });
    writeFileSync(join(worktree, ".git"), "gitdir: elsewhere\n");
    mkdirSync(join(home, "sessions"));
    chmodSync(home, 0o755);
    chmodSync(join(home, "sessions"), 0o755);
    const kept = `[projects."${root}"]\ntrust_level = "trusted"\n`;
    const gone = `[projects."${root}/projects/owner/gone"]\ntrust_level = "trusted"\n`;
    writeFileSync(config, `service_tier = "fast"\n[features]\nfast_mode = true\n${kept}\n${gone}`);

    const contents = apply();
    assertDefaults(contents);
    assert.ok(contents.includes(kept));
    assert.ok(contents.includes(`[projects."${repo}"]\ntrust_level = "trusted"\n`));
    assert.ok(contents.includes(`[projects."${worktree}"]\ntrust_level = "trusted"\n`));
    assert.ok(!contents.includes("owner/gone"));
    assert.equal(statSync(join(home, "sessions")).mode & 0o777, 0o700);
    assert.equal(apply(), contents);
  },
);

test(
  "installed Codex lets the local fragment override a managed key",
  { skip: !codexInstalled },
  (t) => {
    const { root: userHome, apply } = codexConfig(t);
    mkdirSync(join(userHome, ".config/dotfiles"), { recursive: true });
    writeFileSync(
      join(userHome, ".config/dotfiles/codex.json"),
      JSON.stringify({ model: "openai/gpt-6.1-sol", model_provider: "gateway" }),
    );
    const root = apply().split(/^\[/m)[0];
    assert.match(root, /^model = "openai\/gpt-6\.1-sol"$/m);
    assert.match(root, /^model_provider = "gateway"$/m);
    assert.match(root, /^model_reasoning_effort = "medium"$/m);
  },
);

test(
  "installed Codex follows project roots but skips linked children",
  { skip: !codexInstalled },
  (t) => {
    const { root, apply } = codexConfig(t);
    const actual = join(root, "sources");
    mkdirSync(join(actual, "repo/.git"), { recursive: true });
    symlinkSync(actual, join(root, "projects"));
    symlinkSync(join(actual, "repo"), join(actual, "alias"));
    const contents = apply();
    assert.ok(contents.includes(`${root}/projects/repo`));
    assert.ok(!contents.includes(`${root}/projects/alias`));
  },
);

test("installed Codex ignores a missing override target", { skip: !codexInstalled }, (t) => {
  const { root, apply } = codexConfig(t);
  mkdirSync(join(root, ".config/dotfiles"), { recursive: true });
  symlinkSync("missing", join(root, ".config/dotfiles/codex.json"));
  assertDefaults(apply());
});

test("installed Codex tightens group-writable state", { skip: !codexInstalled }, (t) => {
  const { home, config, apply } = codexConfig(t);
  chmodSync(home, 0o775);
  chmodSync(config, 0o664);
  assertDefaults(apply());
  assert.equal(statSync(home).mode & 0o777, 0o700);
  assert.equal(statSync(config).mode & 0o777, 0o600);
});

test("project roots follow CODEX_HOME", () => {
  assert.deepEqual(
    codexProjectRoots("/home/user", {}).map((root) => root.root),
    ["/home/user/projects", "/home/user/.worktrees", "/home/user/.codex/worktrees"],
  );
  assert.deepEqual(
    codexProjectRoots("/home/user", { CODEX_HOME: "/codex-home" }).map((root) => root.root),
    ["/home/user/projects", "/home/user/.worktrees", "/codex-home/worktrees"],
  );
});

test("rejects a local Codex fragment that is not a key path map", (t) => {
  const { root: userHome, run, config } = codexConfig(t);
  mkdirSync(join(userHome, ".config/dotfiles"), { recursive: true });
  writeFileSync(join(userHome, ".config/dotfiles/codex.json"), '{"model": {"nested": 1}}');
  const result = run();
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /codex\.json must be a JSON object/);
  assert.equal(readFileSync(config, "utf8"), "");
});
