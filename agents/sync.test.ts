import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test, type TestContext } from "vite-plus/test";
import type { Runtime } from "./runtime.ts";
import { main } from "./sync.ts";

const repoRoot = resolve(import.meta.dirname, "..");

const resolveFixtureProfile = (args: ReadonlyArray<string>) =>
  args.includes("unknown")
    ? { status: 3, stdout: "", stderr: "unsupported profile" }
    : { status: 0, stdout: "devbox personal\n", stderr: "" };

function fixture(t: TestContext, commands: ReadonlyArray<string>, local?: string) {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-agents-sync-"));
  t.onTestFinished(() => rmSync(root, { force: true, recursive: true }));
  const repoDir = join(root, "repo");
  const home = join(root, "home");
  mkdirSync(join(repoDir, "agents"), { recursive: true });
  mkdirSync(home);
  mkdirSync(join(repoDir, "profiles"));
  copyFileSync(join(repoRoot, "profiles/profiles.json"), join(repoDir, "profiles/profiles.json"));

  if (local !== undefined) {
    writeFileSync(join(repoDir, "agents/local.json"), local, { mode: 0o600 });
  }

  const calls: Array<string> = [];
  const output = { stdout: "", stderr: "" };

  const runtime: Runtime = {
    env: { HOME: home },
    repoDir,
    stdout: { write: (message: string) => void (output.stdout += message) },
    stderr: { write: (message: string) => void (output.stderr += message) },
    commandExists: (command) => commands.includes(command),
    run: (command, args) => {
      if (command.endsWith("/resolve-profile.ts")) {
        return resolveFixtureProfile(args);
      }

      calls.push([command, ...args].join(" "));

      return { status: 0, stdout: "", stderr: "" };
    },
  };

  return { calls, home, output, repoDir, runtime };
}

test("installs the skill that recall ships once per shared skills folder", (t) => {
  for (const [commands, targets] of [
    [["claude", "codex", "opencode"], []],
    [
      ["claude", "codex", "opencode", "recall"],
      ["claude", "codex"],
    ],
    [["opencode", "recall"], ["codex"]],
  ] as const) {
    const { calls, runtime } = fixture(t, commands);
    assert.equal(main(["--update"], runtime), 0);
    assert.deepEqual(
      calls,
      targets.map((target) => `recall skill ${target} --install`),
    );
  }
});

test("stops at a failed recall install and redacts its output", (t) => {
  const { output, runtime, calls } = fixture(t, ["claude", "codex", "recall"]);

  runtime.run = (command, args) => {
    if (command.endsWith("/resolve-profile.ts")) {
      return resolveFixtureProfile(args);
    }

    calls.push([command, ...args].join(" "));

    return { status: 6, stdout: "conflict", stderr: "token=secret-value" };
  };

  assert.equal(main([], runtime), 1);
  assert.deepEqual(calls, ["recall skill claude --install"]);
  assert.match(output.stderr, /exit 6.*conflict.*token=\[REDACTED\]/s);
  assert.doesNotMatch(output.stderr, /secret-value/);
});

test("refuses an unknown profile before installing anything", (t) => {
  const { calls, output, runtime } = fixture(t, ["claude", "recall"]);
  assert.equal(main(["--profile", "unknown"], runtime), 3);
  assert.match(output.stderr, /unsupported profile/);
  assert.deepEqual(calls, []);
});

test("ignores local skills with a warning and keeps their installed files", (t) => {
  const skills = JSON.stringify({ skills: [{ name: "private-name", source: "example/skills" }] });
  const { calls, home, output, runtime } = fixture(t, ["claude"], skills);
  const manifest = join(home, ".agents/skills/private-name/SKILL.md");
  mkdirSync(dirname(manifest), { recursive: true });
  writeFileSync(manifest, "installed");

  assert.equal(main([], runtime), 0);
  assert.match(output.stderr, /Ignoring skills in .*local\.json: ship them in a plugin/);
  assert.doesNotMatch(output.stderr, /private-name/);
  assert.deepEqual(calls, []);
  assert.ok(existsSync(manifest));

  for (const local of ["{}", '{"skills":[]}', '{"plugins":[]}']) {
    const quiet = fixture(t, [], local);
    assert.equal(main([], quiet.runtime), 0);
    assert.equal(quiet.output.stderr, "");
  }
});

test("a switch cannot publish while a standalone skill install is writing", (t) => {
  const { home, output, repoDir, runtime } = fixture(t, ["claude", "recall"]);
  const marker = join(home, ".config/dotfiles/profile");
  mkdirSync(dirname(marker), { recursive: true });
  writeFileSync(marker, "devbox personal\n", { mode: 0o600 });
  let attempts = 0;

  runtime.run = (command, args) => {
    if (command.endsWith("/resolve-profile.ts")) {
      return resolveFixtureProfile(args);
    }

    attempts += 1;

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

    return { status: 0, stdout: "", stderr: "" };
  };

  assert.equal(main([], runtime), 0, output.stderr);
  assert.equal(attempts, 1);
  assert.equal(existsSync(`${marker}.pending`), false);
  assert.equal(existsSync(join(home, ".dotfiles-profile.lock")), false);
});

test("the executable TypeScript entrypoint runs the CLI", () => {
  const result = spawnSync(join(import.meta.dirname, "sync.ts"), ["unexpected"], {
    encoding: "utf8",
  });

  assert.equal(result.status, 2);
  assert.match(result.stderr, /Usage: \.\/agents\/sync\.ts.*\nUnknown argument: unexpected/);
});
