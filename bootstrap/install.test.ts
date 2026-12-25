import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
  symlinkSync,
  statSync,
} from "node:fs";
import { acquireDirectoryLock } from "../lib/lock.ts";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test, type TestContext } from "vite-plus/test";

const source = resolve(import.meta.dirname, "..");
const read = (path: string) => readFileSync(path, "utf8");

const cli = "bootstrap/cli.ts";
const installer = "bootstrap/install.ts";
const guarded = ["apply", "base", "--switch-profile"];

function recoveryFixture(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-recovery-"));
  t.onTestFinished(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, "home");
  const bin = join(root, "bin");
  const config = join(home, ".config/dotfiles");
  const marker = join(config, "profile");
  const pending = `${marker}.pending`;
  const log = join(root, "operations");

  for (const dir of [bin, config, join(root, "profiles")]) {
    mkdirSync(dir, { recursive: true });
  }

  writeFileSync(
    join(root, "profiles/profiles.json"),
    readFileSync(join(source, "profiles/profiles.json")),
  );

  const stub = (file: string, action = ":") => {
    const path = join(root, file);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, `#!/bin/sh\nset -eu\necho ${file} >> "$TEST_LOG"\n${action}\n`, {
      mode: 0o700,
    });
  };

  stub("bin/mise", 'if [ "$STOP" = publish ]; then exit 23; fi');
  stub(
    "bin/systemctl",
    'if [ "$STOP" != policy ]; then exit 1; fi\nif [ "$2" = daemon-reload ]; then exit 91; fi',
  );
  stub("bin/launchctl", 'if [ "$STOP" = policy ] && [ "$1" = disable ]; then exit 91; fi');
  stub("homebrew/brew-bundle.ts");
  stub(
    "bootstrap/apply-dotfiles.ts",
    `if [ "$STOP" = apply ]; then exit 23; fi\nexec "$SOURCE/bootstrap/apply-dotfiles.ts" "$@"`,
  );

  for (const name of ["install-oh-my-zsh", "install-gh-extensions", "configure-codex"]) {
    stub(`bootstrap/${name}.ts`);
  }

  stub(
    "agents/sync.ts",
    `"$SOURCE/agents/resolve-profile.ts" --expected "$2"\nif [ "$STOP" = sync ]; then exit 23; fi`,
  );

  const environment = (file: string, stop = "") => ({
    ...process.env,
    HOME: home,
    TEST_LOG: log,
    SOURCE: source,
    STOP: stop,
    PATH: file.startsWith("agents/") ? bin : `${bin}:${process.env.PATH}`,
    DOTFILES_INSTALL_REPO_ROOT: root,
    MISE_DATA_DIR: process.env.MISE_DATA_DIR ?? join(process.env.HOME ?? "", ".local/share/mise"),
    MISE_GLOBAL_CONFIG_FILE:
      process.env.MISE_GLOBAL_CONFIG_FILE ??
      join(process.env.HOME ?? "", ".config/mise/config.toml"),
    XDG_CONFIG_HOME: join(home, ".config"),
    XDG_CACHE_HOME: join(home, ".cache"),
    XDG_DATA_HOME: join(home, ".local/share"),
    XDG_STATE_HOME: join(home, ".local/state"),
  });

  const run = (file: string, args: Array<string>, stop = "") =>
    spawnSync(process.execPath, [join(source, file), ...args], {
      env: environment(file, stop),
      encoding: "utf8",
    });

  const save = (value: string) => writeFileSync(marker, `${value}\n`, { mode: 0o600 });
  save("devbox personal");
  const settings = join(home, ".claude/settings.json");
  mkdirSync(dirname(settings), { recursive: true });

  const gateway = JSON.stringify({
    baseUrl: "https://example.test/v1",
    keyCommand: "fixture-only",
  });

  writeFileSync(join(config, "gatewai.json"), gateway);

  return { run, environment, save, root, home, config, marker, pending, log, settings, gateway };
}

for (const direct of [false, true]) {
  test(`first ${direct ? "direct" : "operator"} apply keeps the selection after host policy fails`, (t) => {
    const { run, home, marker, pending, root } = recoveryFixture(t);
    rmSync(marker);
    const command = direct ? "bootstrap/apply-dotfiles.ts" : cli;
    const args = direct ? ["--profile", "devbox personal"] : ["apply", "devbox", "--personal"];

    if (!direct) {
      const invalid = run(cli, [...args, "--agent-source", join(root, "missing")]);
      assert.equal(invalid.status, 2, invalid.stderr);
      assert.equal(existsSync(marker), false);
    }

    const failed = run(command, args, "policy");
    assert.equal(failed.status, 91, failed.stderr);
    assert.doesNotMatch(failed.stdout, /dotfiles applied/);

    if (process.platform === "darwin") {
      assert.ok(existsSync(join(home, "Library/LaunchAgents/local.dotfiles.opencode.plist")));
    }

    assert.equal(read(marker), "devbox personal\n");
    assert.equal(existsSync(pending), false);
    const preview = run(cli, ["diff"]);
    assert.equal(preview.status, 0, preview.stderr);
    assert.match(preview.stdout, /for devbox personal:/);
    assert.equal(run(cli, ["apply", "base"]).status, 2);
    const retry = run(cli, ["apply"]);
    assert.equal(retry.status, 0, retry.stderr);
    assert.match(retry.stdout, /dotfiles applied for devbox personal/);
    assert.equal(read(marker), "devbox personal\n");
  });
}

test.runIf(process.platform === "linux")(
  "agent setup validates configuration before reserving the account and keeps it after a runtime failure",
  (t) => {
    const { root, home, marker, log } = recoveryFixture(t);
    rmSync(marker);
    const config = join(home, ".config/mise/config.toml");
    mkdirSync(dirname(config), { recursive: true });
    writeFileSync(config, "invalid toml");

    const apply = (...args: Array<string>) =>
      spawnSync(process.execPath, [join(source, installer), ...args], {
        env: { HOME: home, PATH: join(root, "bin"), TEST_LOG: log, STOP: "publish" },
        encoding: "utf8",
      });

    assert.equal(apply("--profile", "agent").status, 1);
    assert.equal(existsSync(marker), false);
    rmSync(config);
    const failed = apply("--profile", "agent");
    assert.equal(failed.status, 1, failed.stderr);
    assert.doesNotMatch(failed.stdout, /changes/);
    assert.equal(read(log), "bin/mise\n");
    assert.equal(read(marker), "agent\n");
    assert.equal(apply("--profile", "base", "--switch-profile").status, 2);
    assert.equal(apply().status, 1);
    assert.equal(read(log), "bin/mise\nbin/mise\n");
  },
);

test(
  "scheduled maintenance waits for a competing writer, then applies",
  { timeout: 60_000 },
  async (t) => {
    const { environment, home, log } = recoveryFixture(t);
    const unlock = acquireDirectoryLock(join(home, ".dotfiles-profile.lock"));

    const child = spawn(process.execPath, [join(source, installer), "--maintenance"], {
      env: environment(installer),
      stdio: ["ignore", "ignore", "pipe"],
    });

    t.onTestFinished(() => void child.kill());

    const closed = new Promise<number | null>((finish) => {
      child.once("close", finish);
    });

    let stderr = "";
    let released = false;

    child.stderr.setEncoding("utf8").on("data", (chunk: string) => {
      stderr += chunk;

      if (!released && stderr.includes("waiting up to 15 minutes")) {
        released = true;
        unlock();
      }
    });

    const status = await closed;
    assert.match(stderr, /waiting up to 15 minutes/);
    assert.equal(status, 0, stderr);
    assert.match(read(log), /agents\/sync\.ts/);
  },
);

test("competing writers, source changes and unsafe markers stop before setup", (t) => {
  const { run, save, root, home, config, marker, pending, log } = recoveryFixture(t);
  symlinkSync(process.execPath, join(root, "bin/node"));
  const unlock = acquireDirectoryLock(join(home, ".dotfiles-profile.lock"));

  try {
    assert.match(run(cli, guarded).stderr, /profile lock/);

    const result = run("agents/sync.ts", ["--profile", "devbox personal"]);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /profile lock/);
  } finally {
    unlock();
  }

  assert.notEqual(run(cli, ["apply", "base", "--agent-source", root]).status, 0);
  assert.notEqual(run(cli, [...guarded, "--agent-source", root]).status, 0);
  const missing = run(cli, ["apply", "--agent-source", join(root, "absent")]);
  assert.equal(missing.status, 2);
  assert.match(missing.stderr, /existing directory/);
  assert.equal(existsSync(join(config, "agent-source")), false);
  assert.equal(run("bootstrap/apply-dotfiles.ts", ["--profile", "base"]).status, 2);
  chmodSync(config, 0o777);
  const unsafe = run("verify/bootstrap.ts", []);
  assert.equal(unsafe.status, 3);
  assert.ok(unsafe.stderr.includes(`unsafe directory: ${config}`), unsafe.stderr);
  assert.doesNotMatch(unsafe.stderr, /chmod 600/);
  chmodSync(config, 0o700);
  assert.equal(existsSync(pending), false);
  assert.equal(existsSync(log), false);
  chmodSync(marker, 0o666);
  assert.match(run(installer, ["--profile", "base", "--switch-profile"]).stderr, /unsafe/);
  chmodSync(marker, 0o600);
  save("invalid");
  assert.match(run(cli, guarded).stderr, /corrupt/);
  rmSync(marker);
  symlinkSync(join(root, "missing"), marker);
  assert.match(run(cli, guarded).stderr, /unsafe/);
  rmSync(marker);
  save("devbox personal");
  symlinkSync(join(root, "missing"), pending);
  assert.match(run(cli, guarded).stderr, /unsafe/);
  rmSync(pending);
  assert.equal(existsSync(log), false);
});

test("the installer delegates the held lock to a real agent sync during a switch", (t) => {
  const { root, run, pending } = recoveryFixture(t);
  symlinkSync(process.execPath, join(root, "bin/node"));
  writeFileSync(
    join(root, "agents/sync.ts"),
    `#!/bin/sh\nPATH="${join(root, "bin")}" exec "$SOURCE/agents/sync.ts" "$@"\n`,
  );
  const result = run(cli, guarded);
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /^Done\.$/m);
  assert.equal(existsSync(pending), false);

  if (process.platform === "darwin") {
    assert.match(result.stderr, /Photos analysis remains disabled/);
  }
});

test("a guarded switch resumes only forward across apply, publication and agent sync", (t) => {
  const { run, save, config, marker, pending, log, settings, gateway } = recoveryFixture(t);
  writeFileSync(
    settings,
    JSON.stringify({
      apiKeyHelper: "fixture-only",
      env: {
        ANTHROPIC_BASE_URL: "https://example.test",
        ENABLE_CLAUDEAI_MCP_SERVERS: "false",
        KEEP: "value",
      },
    }),
  );

  for (const stop of ["apply", "publish", "sync"]) {
    const result = run(cli, guarded, stop);
    assert.equal(result.status, 23, result.stderr);
    assert.deepEqual(JSON.parse(read(pending)), { from: "devbox personal", to: "base" });
    assert.equal(read(marker), stop === "apply" ? "devbox personal\n" : "base\n");
    const before = read(log);

    for (const [file, args] of [
      [installer, ["--maintenance"]],
      [cli, ["apply"]],
      [cli, ["check"]],
      [cli, ["apply", "devbox", "--switch-profile"]],
      ["agents/resolve-profile.ts", ["--expected", "base"]],
    ] as const) {
      const rejected = run(file, [...args]);
      assert.notEqual(rejected.status, 0);
      assert.match(rejected.stderr, /\.\/dotfiles apply base --switch-profile/);
    }

    assert.equal(read(log), before);
  }

  save("devbox");
  assert.match(run(cli, guarded).stderr, /inconsistent/);
  save("base");
  const retry = run(cli, guarded);
  assert.equal(retry.status, 0, retry.stderr);
  assert.equal(existsSync(pending), false);
  assert.equal(read(join(config, "gatewai.json")), gateway);
  assert.doesNotMatch(
    read(settings),
    /fixture-only|ANTHROPIC_BASE_URL|ENABLE_CLAUDEAI_MCP_SERVERS/,
  );
  assert.match(read(settings), /KEEP/);
});

test("one apply settles the Claude settings that a plugin install changes", (t) => {
  const { root, run, settings } = recoveryFixture(t);
  writeFileSync(
    join(root, "agents/sync.ts"),
    `#!${process.execPath}
const fs = require("node:fs");
const path = ${JSON.stringify(settings)};
const current = JSON.parse(fs.readFileSync(path, "utf8"));
fs.writeFileSync(path, JSON.stringify({ ...current, enabledPlugins: { "kit@kit": true } }));
`,
  );
  const first = run(cli, ["apply"]);
  assert.equal(first.status, 0, first.stderr);
  const settled = read(settings);
  assert.deepEqual(JSON.parse(settled).enabledPlugins, { "kit@kit": true, "kit@inline": false });
  assert.equal(run("bootstrap/apply-dotfiles.ts", ["--profile", "devbox personal"]).status, 0);
  assert.equal(read(settings), settled);
});

test("repeat maintenance leaves the saved selection in place", (t) => {
  const { run, marker } = recoveryFixture(t);
  const installed = statSync(marker).ino;

  for (let i = 0; i < 2; i++) {
    const result = run(installer, ["--maintenance"]);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(statSync(marker).ino, installed);
  }
});

test("migration preserves personal setup and a later switch keeps local overrides", (t) => {
  const { run, save, root, home, config, marker, log, settings } = recoveryFixture(t);
  save("personal-devbox");
  assert.match(
    run(installer, ["--maintenance"]).stderr,
    /\.\/dotfiles apply devbox --personal --switch-profile/,
  );
  assert.equal(existsSync(log), false);
  const migration = run(cli, ["apply", "devbox", "--personal", "--switch-profile"]);
  assert.equal(migration.status, 0, migration.stderr);
  assert.equal(read(marker), "devbox personal\n");
  const bare = run(cli, ["apply", "--agent-source", root]);
  assert.equal(bare.status, 0, bare.stderr);
  assert.equal(read(join(config, "agent-source")), `${root}\n`);
  assert.equal(read(marker), "devbox personal\n");
  const plist = join(home, "Library/LaunchAgents/local.dotfiles.opencode.plist");

  if (process.platform === "darwin") {
    assert.ok(existsSync(plist));
  }

  writeFileSync(
    join(config, "gatewai.json"),
    JSON.stringify({ keyCommand: "changed", baseUrl: "https://example.test/v1" }),
  );
  const switched = run(cli, guarded);
  assert.equal(switched.status, 0, switched.stderr);
  assert.match(switched.stderr, /Kept modified or unverified Claude gateway/);
  assert.doesNotMatch(switched.stderr, /fixture-only/);
  assert.match(read(settings), /fixture-only/);
  assert.equal(existsSync(plist), false);
  const personal = run(cli, ["apply", "devbox", "--personal", "--switch-profile"]);
  assert.equal(personal.status, 0, personal.stderr);

  if (process.platform === "darwin") {
    writeFileSync(plist, "custom startup\n");
  }

  writeFileSync(
    join(config, "claude-settings.json"),
    JSON.stringify({ apiKeyHelper: "changed", env: { ENABLE_CLAUDEAI_MCP_SERVERS: "false" } }),
    { mode: 0o600 },
  );
  rmSync(join(config, "agent-source"));
  const local = run(cli, guarded);
  assert.equal(local.status, 0, local.stderr);
  assert.match(local.stderr, /Kept modified or unverified Claude MCP/);
  assert.match(read(settings), /ENABLE_CLAUDEAI_MCP_SERVERS/);
  assert.match(read(settings), /ANTHROPIC_BASE_URL/);

  if (process.platform === "darwin") {
    assert.equal(read(plist), "custom startup\n");
    assert.match(local.stderr, /Kept .*local.dotfiles.opencode.plist/);
  }
});

for (const maintenance of [false, true]) {
  test(`unknown steps fail before any ${maintenance ? "maintenance" : "setup"} command`, (t) => {
    const root = mkdtempSync(join(tmpdir(), "dotfiles-invalid-steps-"));
    t.onTestFinished(() => rmSync(root, { recursive: true, force: true }));

    const model = JSON.parse(readFileSync(join(source, "profiles/profiles.json"), "utf8"));

    model.base.installSteps = [
      "apply-dotfiles",
      "install-runtimes",
      "install-repository-dependencies",
      "not-a-real-step",
    ];
    mkdirSync(join(root, "profiles"), { recursive: true });
    writeFileSync(join(root, "profiles/profiles.json"), JSON.stringify(model));

    for (const file of ["bootstrap/apply-dotfiles.ts", "homebrew/brew-bundle.ts", "bin/mise"]) {
      const path = join(root, file);
      mkdirSync(dirname(path), { recursive: true });
      writeFileSync(path, '#!/bin/sh\nprintf invoked >> "$TEST_LOG"\n', { mode: 0o700 });
    }

    const log = join(root, "commands");

    const result = spawnSync(
      process.execPath,
      [
        join(source, "bootstrap/install.ts"),
        "--profile",
        "base",
        ...(maintenance ? ["--maintenance"] : []),
      ],
      {
        encoding: "utf8",
        env: {
          ...process.env,
          HOME: root,
          DOTFILES_INSTALL_REPO_ROOT: root,
          MISE_DATA_DIR: join(root, "mise"),
          PATH: `${join(root, "bin")}:${process.env.PATH}`,
          TEST_LOG: log,
        },
      },
    );

    assert.equal(result.status, 2, result.stderr);
    assert.match(result.stderr, /\["installSteps"\]\[3\]/);
    assert.equal(existsSync(log), false, "validation must precede every mutating command");
  });
}

test("apply keeps the recorded profile unless --switch-profile is given", (t) => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-switch-profile-"));
  t.onTestFinished(() => rmSync(root, { recursive: true, force: true }));

  const model = JSON.parse(readFileSync(join(source, "profiles/profiles.json"), "utf8"));

  model.base.installSteps = [
    "apply-dotfiles",
    "install-runtimes",
    "install-repository-dependencies",
  ];
  mkdirSync(join(root, "profiles"), { recursive: true });
  writeFileSync(join(root, "profiles/profiles.json"), JSON.stringify(model));

  for (const file of ["bootstrap/apply-dotfiles.ts", "bin/mise"]) {
    const path = join(root, file);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, '#!/bin/sh\nprintf "%s\\n" "$0" >> "$TEST_LOG"\n', { mode: 0o700 });
  }

  const marker = join(root, ".config/dotfiles/profile");
  const log = join(root, "commands");

  const install = (...extra: Array<string>) => {
    rmSync(log, { force: true });

    return spawnSync(
      process.execPath,
      [join(source, "bootstrap/install.ts"), "--profile", "base", ...extra],
      {
        encoding: "utf8",
        env: {
          ...process.env,
          HOME: root,
          DOTFILES_INSTALL_REPO_ROOT: root,
          DOTFILES_PROFILE_FILE: undefined,
          MISE_DATA_DIR: join(root, "mise"),
          PATH: `${join(root, "bin")}:${process.env.PATH}`,
          TEST_LOG: log,
        },
      },
    );
  };

  const fresh = install();
  assert.equal(fresh.status, 0, fresh.stderr);
  assert.ok(existsSync(log));

  mkdirSync(dirname(marker), { recursive: true });
  writeFileSync(marker, "base\n", { mode: 0o600 });
  const same = install();
  assert.equal(same.status, 0, same.stderr);

  writeFileSync(marker, "workstation\n", { mode: 0o600 });
  const refused = install();
  assert.equal(refused.status, 2);
  assert.match(refused.stderr, /recorded as workstation.*--switch-profile/);
  assert.equal(existsSync(log), false, "a refused switch must precede every mutating command");

  const switched = install("--switch-profile");
  assert.equal(switched.status, 0, switched.stderr);
  assert.ok(existsSync(log));

  const preview = install("--print-steps");
  assert.equal(preview.status, 0, preview.stderr);
});
