import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { test } from "vite-plus/test";
import { writeLayer } from "./layer-fixture.ts";
import { agentDirectories, FixtureRuntime } from "./runtime-fixture.ts";
import { createRuntime } from "./runtime.ts";
import { main } from "./sync.ts";

const repoRoot = resolve(import.meta.dirname, "..");

function fixture(commands: ReadonlyArray<string>, local?: string) {
  const { repoDir, home } = agentDirectories();
  writeLayer(repoDir, "base", { mcps: [{ name: "shared", url: "https://mcp.fixture.test/mcp" }] });

  if (local !== undefined) {
    writeFileSync(join(repoDir, "agents/local.json"), local, { mode: 0o600 });
  }

  const runtime = new FixtureRuntime(repoDir, home, commands);
  runtime.profile = "devbox personal";
  runtime.fail("claude mcp get shared", "not found");
  runtime.allow(
    "claude mcp add -t http -s user shared https://mcp.fixture.test/mcp",
    "codex mcp get shared",
    "codex mcp add shared --url https://mcp.fixture.test/mcp",
  );

  return { home, repoDir, runtime };
}

test("installs the skill that recall ships once per shared skills folder", () => {
  for (const [commands, targets] of [
    [["claude", "codex"], []],
    [
      ["claude", "codex", "opencode", "recall"],
      ["claude", "codex"],
    ],
    [["opencode", "recall"], ["codex"]],
  ] as const) {
    const { runtime } = fixture(commands);
    const installs = targets.map((target) => `skill ${target} --install`);
    runtime.allow(...installs.map((args) => `recall ${args}`));
    assert.equal(main(["--update"], runtime), 0, runtime.stderr.value);
    assert.deepEqual(runtime.argsFor("recall"), installs);
  }
});

test("a failed stage is redacted and reported without stopping the others", () => {
  const { home, runtime } = fixture(["claude", "opencode", "recall"]);
  const state = join(home, ".local/state/dotfiles/agents");
  writeFileSync(join(state, "plugins.lock.json"), "broken");
  const conflict = { status: 6, stdout: "conflict", stderr: "token=secret-value" };
  runtime.replies.set("recall skill claude --install", conflict);
  runtime.replies.set("recall skill codex --install", conflict);

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /exit 6.*conflict.*token=\[REDACTED\]/s);
  assert.doesNotMatch(runtime.stderr.value, /secret-value/);
  assert.match(runtime.stderr.value, /Plugin sync failed: Invalid managed plugin lock/);
  assert.ok(runtime.calls.includes("claude mcp get shared"));
  assert.ok(existsSync(join(state, "mcps.lock.json")));
  assert.doesNotMatch(runtime.stdout.value, /Done\./);
});

test("an invalid MCP entry stops the sync before any harness command", () => {
  const { repoDir, runtime } = fixture(["claude", "codex", "recall"]);
  writeLayer(repoDir, "base", { mcps: [{ name: "shared", url: "http://mcp.fixture.test" }] });

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /url must use https/);
  assert.deepEqual(runtime.calls, []);
});

test.each([
  ["unknown", 2, /unsupported expected profile: unknown/],
  ["base", 3, /expected profile base but the profile marker contains devbox personal/],
])("refuses profile %s before installing anything", (profile, status, reason) => {
  const { home, runtime } = fixture(["claude", "recall"]);
  const marker = join(home, ".config/dotfiles/profile");
  mkdirSync(dirname(marker), { recursive: true });
  writeFileSync(marker, "devbox personal\n", { mode: 0o600 });
  const resolver = createRuntime({ HOME: home, PATH: dirname(process.execPath) });
  const run = runtime.run.bind(runtime);
  runtime.run = (command, args, options) =>
    command === join(import.meta.dirname, "resolve-profile.ts")
      ? resolver.run(command, args, options)
      : run(command, args, options);

  assert.equal(main(["--profile", profile], runtime), status, runtime.stderr.value);
  assert.match(runtime.stderr.value, reason);
  assert.deepEqual(runtime.calls, []);
});

test("ignores local skills with a warning and keeps their installed files", () => {
  const skills = JSON.stringify({ skills: [{ name: "private-name", source: "example/skills" }] });
  const { home, runtime } = fixture(["claude"], skills);
  const manifest = join(home, ".agents/skills/private-name/SKILL.md");
  mkdirSync(dirname(manifest), { recursive: true });
  writeFileSync(manifest, "installed");

  assert.equal(main([], runtime), 0);
  assert.match(runtime.stderr.value, /Ignoring skills in .*local\.json: ship them in a plugin/);
  assert.doesNotMatch(runtime.stderr.value, /private-name/);
  assert.deepEqual(runtime.argsFor("recall"), []);
  assert.ok(existsSync(manifest));

  for (const local of ["{}", '{"skills":[]}', '{"plugins":[]}']) {
    const quiet = fixture([], local);
    assert.equal(main([], quiet.runtime), 0);
    assert.equal(quiet.runtime.stderr.value, "");
  }
});

test("a switch cannot publish while a standalone skill install is writing", () => {
  const { home, repoDir, runtime } = fixture(["claude", "recall"]);
  const marker = join(home, ".config/dotfiles/profile");
  mkdirSync(dirname(marker), { recursive: true });
  writeFileSync(marker, "devbox personal\n", { mode: 0o600 });
  runtime.replies.set("recall skill claude --install", () => {
    const result = spawnSync(
      process.execPath,
      [join(repoRoot, "bootstrap/install.ts"), "--profile", "base", "--switch-profile"],
      {
        env: { HOME: home, PATH: "/usr/bin:/bin", DOTFILES_INSTALL_REPO_ROOT: repoDir },
        encoding: "utf8",
      },
    );

    assert.equal(result.status, 3, result.stderr);
    assert.match(result.stderr, /profile lock/);

    return {};
  });

  assert.equal(main([], runtime), 0, runtime.stderr.value);
  assert.deepEqual(runtime.argsFor("recall"), ["skill claude --install"]);
  assert.equal(existsSync(`${marker}.pending`), false);
  assert.equal(existsSync(join(home, ".dotfiles-profile.lock")), false);
});

test("prints help without applying", () => {
  const { runtime } = fixture(["claude"]);
  assert.equal(main(["--help"], runtime), 0);
  assert.match(
    runtime.stdout.value,
    /Usage: \.\/agents\/sync\.ts \[--profile PROFILE\] \[--update\]/,
  );
  assert.deepEqual(runtime.calls, []);
});

test("the executable TypeScript entrypoint runs the CLI", () => {
  const result = spawnSync(join(import.meta.dirname, "sync.ts"), ["unexpected"], {
    encoding: "utf8",
  });

  assert.equal(result.status, 2);
  assert.match(result.stderr, /Usage: \.\/agents\/sync\.ts.*\nUnknown argument: unexpected/);
});
