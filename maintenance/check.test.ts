#!/usr/bin/env node

import assert from "node:assert/strict";
import { mkdir, mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { Effect, Exit, Schema } from "effect";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { afterAll, test } from "vite-plus/test";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";

import type { ProfileConfig } from "../profiles/model.ts";
import { facts } from "../profiles/selection.ts";
import {
  collectMaintenanceSnapshot,
  collectMaintenanceSnapshotEffect,
  parseBrewBacklog,
} from "./check.ts";
import type { CommandRunner, MaintenanceContext, RawCommandResult } from "./check.ts";

const profileConfig = {
  capabilities: {
    devbox: false,
    workstation: true,
    personal: false,
    tailscale: false,
  },
  brewfiles: ["homebrew/Brewfile"],
  agentLayers: ["base"],
  installSteps: ["apply-dotfiles", "install-runtimes", "install-repository-dependencies"],
} as const satisfies ProfileConfig;

const emptyMiseRoot = mkdtempSync(join(tmpdir(), "maintenance-empty-mise-"));

for (const directory of [
  "chezmoi/.chezmoitemplates/linux",
  "chezmoi/.chezmoitemplates/darwin",
  "chezmoi/.chezmoitemplates/devbox",
  ".config/mise",
]) {
  mkdirSync(join(emptyMiseRoot, directory), { recursive: true });
}

for (const file of [
  "chezmoi/.chezmoitemplates/mise.toml",
  "chezmoi/.chezmoitemplates/linux/mise.toml",
  "chezmoi/.chezmoitemplates/darwin/mise.toml",
  "chezmoi/.chezmoitemplates/devbox/mise.toml",
  ".config/mise/config.toml",
]) {
  writeFileSync(join(emptyMiseRoot, file), "[tools]\n");
}

afterAll(() => rm(emptyMiseRoot, { recursive: true, force: true }));

function context(): MaintenanceContext {
  return {
    cwd: emptyMiseRoot,
    env: { HOME: emptyMiseRoot, USER: "fixture" },
    home: emptyMiseRoot,
    hostname: "fixture-host",
    ownsHomebrew: false,
    arch: "arm64",
    platform: "linux",
    profile: "workstation",
    profileConfig,
    repoRoot: emptyMiseRoot,
    user: "fixture",
    verify: false,
  };
}

function result(stdout: string, status = 0): RawCommandResult {
  return { status, stdout, stderr: "" };
}

const cacheServer = {
  advice: { connectTimeout: 0.5, supportsUrgency: true, validUntil: "2026-11-02 08:57:51 +0000" },
  favored: false,
  guid: "00000000-0000-4000-8000-000000000000",
  healthy: true,
  hostport: "192.0.2.10:59308",
  rank: 1,
};

const contentCacheLocator = JSON.stringify({
  results: {
    "public IP address": "203.0.113.1",
    system: {
      "might have": true,
      "refreshed servers": {
        "all servers": [cacheServer],
        "personal caching": [],
        "shared caching": [cacheServer],
      },
    },
  },
});

function hostRunner(
  override: (command: string, args: ReadonlyArray<string>) => RawCommandResult | undefined = () =>
    undefined,
): CommandRunner {
  return async (command, args) =>
    override(command, args) ??
    (command === "df"
      ? result(
          "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk 100 40 60 40% /\n",
        )
      : command === "tailscale" && args[0] === "status"
        ? result(JSON.stringify({ BackendState: "Running", Self: { Online: true }, Peer: {} }))
        : command === "mise" || (command === "npm" && args[0] === "outdated")
          ? result("{}")
          : result("1.0.0\n"));
}

const Named = Schema.Struct({ name: Schema.String });

const ReconciledBacklog = Schema.Struct({
  casks: Schema.Array(Named),
  record_lag: Schema.Array(Named),
  cask_verification: Schema.Array(Schema.Struct({ status: Schema.String })),
});

test("single-owner Darwin devboxes retain the service probe without shared Homebrew", async () => {
  const calls: Array<Array<string>> = [];
  await collectMaintenanceSnapshot(
    {
      ...context(),
      platform: "darwin",
      profile: "devbox personal",
      profileConfig: {
        ...profileConfig,
        agentLayers: [],
        capabilities: { ...profileConfig.capabilities, devbox: true, workstation: false },
      },
    },
    async (command, args) => {
      calls.push([command, ...args]);

      return result("");
    },
  );
  assert.ok(
    calls.some((call) => call.includes(join(emptyMiseRoot, "verify/darwin/devbox-services.ts"))),
  );
});

for (const [name, expected] of [
  ["base personal", false],
  ["workstation", false],
  ["workstation personal", true],
  ["devbox", true],
  ["devbox managed", false],
] as const) {
  test(`${name} host checks ${expected ? "require" : "skip"} the Tailscale probes`, async () => {
    const snapshot = await collectMaintenanceSnapshot(
      {
        ...context(),
        ownsHomebrew: true,
        profile: name,
        profileConfig: {
          ...profileConfig,
          agentLayers: [],
          capabilities: facts(name),
        },
      },
      hostRunner((command) =>
        command === "brew" ? result('{"formulae":[],"casks":[]}') : undefined,
      ),
    );

    for (const key of ["tailscale_status", "tailscale_version"]) {
      assert.equal(snapshot.probes[key]?.required, expected ? true : undefined);
    }

    assert.equal(snapshot.summary.required_failures, 0);
  });
}

test("Homebrew backlog parsing keeps exact installed and current versions", () => {
  assert.deepEqual(
    parseBrewBacklog(
      '{"formulae":[{"name":"jq","installed_versions":["1.7"],"current_version":"1.8","pinned":true}],"casks":[{"name":"example","installed_versions":["1.0"],"current_version":"2.0","auto_updates":false}]}',
    ),
    {
      formulae: [{ name: "jq", installed_versions: ["1.7"], current_version: "1.8" }],
      casks: [{ name: "example", installed_versions: ["1.0"], current_version: "2.0" }],
    },
  );
});

for (const [update, calls, summary] of [
  [0, [["update"], ["outdated", "--greedy", "--json=v2"]], "clean"],
  [1, [["update"]], "incomplete"],
] as const) {
  test(`Homebrew metadata refresh precedes the greedy inventory (update exit ${update})`, async () => {
    const brewCalls: Array<Array<string>> = [];

    const snapshot = await collectMaintenanceSnapshot(
      {
        ...context(),
        env: { ...context().env, HOMEBREW_NO_AUTO_UPDATE: "1" },
        ownsHomebrew: true,
        profileConfig: { ...profileConfig, agentLayers: [] },
      },
      hostRunner((command, args) => {
        if (command !== "brew") {
          return undefined;
        }

        brewCalls.push([...args]);

        return args[0] === "update" ? result("", update) : result('{"formulae":[],"casks":[]}');
      }),
    );

    assert.deepEqual(brewCalls, calls);
    assert.equal(snapshot.summary.status, summary);

    if (update !== 0) {
      assert.equal(snapshot.probes.brew_outdated_greedy?.status, "failed");
      assert.equal(snapshot.probes.brew_outdated_greedy?.error, "brew update failed: exit 1");
    }
  });
}

test("maintenance probes run concurrently and summarize package drift", async () => {
  let active = 0;
  let maxActive = 0;
  const host = hostRunner();

  const runner: CommandRunner = async (command, args, options) => {
    active += 1;
    maxActive = Math.max(maxActive, active);

    if (maxActive === 1) {
      await new Promise<void>((resolve, reject) => {
        queueMicrotask(() => {
          if (maxActive > 1) {
            resolve();
          } else {
            reject(new Error("maintenance probes ran sequentially"));
          }
        });
      });
    }

    active -= 1;

    return host(command, args, options);
  };

  const snapshot = await collectMaintenanceSnapshot(
    { ...context(), profileConfig: { ...profileConfig, agentLayers: [] } },
    runner,
  );

  assert.ok(maxActive > 1);
  assert.equal(snapshot.summary.required_failures, 0);
  assert.equal(snapshot.summary.backlog_count, 0);
  assert.equal(snapshot.summary.status, "clean");
});

const missingCommandRunner: CommandRunner = async () => ({
  status: 127,
  stdout: "",
  stderr: "",
  error: Object.assign(new Error("missing"), { code: "ENOENT" }),
});

test("missing required commands make the snapshot incomplete without throwing", async () => {
  const snapshot = await collectMaintenanceSnapshot(
    { ...context(), profileConfig: { ...profileConfig, agentLayers: [] } },
    missingCommandRunner,
  );

  assert.equal(snapshot.summary.status, "incomplete");
  assert.ok(snapshot.summary.required_failures > 0);
  assert.equal(snapshot.probes.system?.status, "unavailable");
});

for (const [name, output, status, summary] of [
  ["no updates", result("No new software available.\n"), "current", "clean"],
  ["a pending update", result("* Label: macOS 27.3.1-26C91\n"), "updates_available", "attention"],
  ["a failed scan", result("", 1), "unknown", "incomplete"],
] as const) {
  test(`macOS maintenance reports ${name}`, async () => {
    const snapshot = await collectMaintenanceSnapshot(
      { ...context(), platform: "darwin" },
      hostRunner((command) => {
        if (command === "softwareupdate") {
          return output;
        }

        return command === "AssetCacheLocatorUtil" ? result(contentCacheLocator) : undefined;
      }),
    );

    assert.equal(snapshot.summary.software_update_status, status);
    assert.equal(snapshot.summary.status, summary);
    assert.deepEqual(snapshot.probes.content_cache?.value, [
      { hostport: "192.0.2.10:59308", healthy: true },
    ]);
  });
}

test("interrupting the collector reaps every owned probe before completing", async (t) => {
  const root = await mkdtemp(join(tmpdir(), "maintenance-cancellation-"));
  const bin = join(root, "bin");
  const pids = join(root, "pids");
  await mkdir(bin);
  await mkdir(pids);
  const controller = new AbortController();
  const commands = ["mise", "npm", "node", "codex", "claude"];

  for (const command of commands) {
    await writeFile(
      join(bin, command),
      `#!${process.execPath}
process.on('SIGTERM', () => {});
require('node:fs').writeFileSync(${JSON.stringify(pids)} + '/' + process.pid, 'ready');
setTimeout(() => process.exit(9), 5000);
`,
      { mode: 0o700 },
    );
  }

  const completion = Effect.runPromiseExit(
    collectMaintenanceSnapshotEffect({
      ...context(),
      cwd: root,
      env: { PATH: bin },
      home: root,
      repoRoot: root,
      profileConfig: {
        ...profileConfig,
        agentLayers: [],
        capabilities: { ...profileConfig.capabilities, workstation: false },
      },
    }),
    { signal: controller.signal },
  );

  t.onTestFinished(async () => {
    controller.abort();
    await completion;
    await rm(root, { recursive: true, force: true });
  });
  const deadline = performance.now() + 4000;
  let started: Array<string>;

  do {
    started = await readdir(pids);
    assert.ok(performance.now() < deadline, "probes did not start");

    if (started.length < commands.length + 1) {
      await delay(20);
    }
  } while (started.length < commands.length + 1);

  controller.abort();
  const exit = await completion;
  assert.equal(Exit.isFailure(exit), true);

  for (const pid of started) {
    assert.throws(() => process.kill(Number(pid), 0), { code: "ESRCH" });
  }
});

test("npm inventory distinguishes outdated packages from error envelopes and malformed output", async () => {
  for (const [stdout, status, expected, count] of [
    [
      JSON.stringify({ example: { current: "1.0.0", wanted: "1.1.0", latest: "2.0.0" } }),
      1,
      "ok",
      1,
    ],
    ["{}", 0, "ok", 0],
    [
      JSON.stringify({
        error: { code: "E401", summary: "fixture failure", detail: "private diagnostic" },
      }),
      1,
      "failed",
      0,
    ],
    [JSON.stringify({ example: { latest: 42 } }), 1, "failed", 0],
    ["private malformed diagnostic", 1, "failed", 0],
  ] as const) {
    const snapshot = await collectMaintenanceSnapshot(
      {
        ...context(),
        profileConfig: {
          ...profileConfig,
          agentLayers: [],
          capabilities: { ...profileConfig.capabilities, workstation: false },
        },
      },
      async (command) => (command === "npm" ? result(stdout, status) : result("{}")),
    );

    assert.equal(snapshot.probes.npm_outdated.status, expected);
    assert.equal(snapshot.summary.backlog_count, count);

    if (expected === "failed") {
      assert.equal(snapshot.summary.status, "incomplete");
      assert.ok(snapshot.summary.required_failures > 0);
      assert.equal(snapshot.probes.npm_outdated.error, "npm returned an invalid update inventory");
    }
  }
});

test("SSH agent probes preserve the installed wrapper outside the inherited PATH", async (t) => {
  const home = await mkdtemp(join(tmpdir(), "dotfiles-ssh-probe-"));
  t.onTestFinished(() => rm(home, { recursive: true, force: true }));
  await mkdir(join(home, ".local/bin"), { recursive: true });
  await writeFile(join(home, ".local/bin/claude"), "#!/bin/sh\necho wrapper-version\n", {
    mode: 0o700,
  });
  const { runProcess } = await import("./probes.ts");

  const collect = () =>
    collectMaintenanceSnapshot(
      {
        ...context(),
        home,
        cwd: home,
        env: { PATH: "/usr/bin:/bin" },
        profileConfig: { ...profileConfig, agentLayers: [] },
      },
      (command, args, options) =>
        command === "claude" ? runProcess(command, args, options) : Promise.resolve(result("{}")),
    );

  const snapshot = await collect();
  assert.equal(snapshot.probes.version_claude.status, "ok");
  assert.equal(snapshot.probes.version_claude.value, "wrapper-version");
  await rm(join(home, ".local/bin/claude"));
  const missing = await collect();
  assert.equal(missing.probes.version_claude.status, "unavailable");
});

for (const inventoryAvailable of [true, false]) {
  test(`cask backlog retains unverified versions when inventory is ${inventoryAvailable ? "available" : "failed"}`, async () => {
    const casks = ["current", "outdated", "unknown", "compound"].map((name) => ({
      name,
      installed_versions: ["1.0"],
      current_version: name === "compound" ? "2.0,20" : "2.0",
    }));

    const snapshot = await collectMaintenanceSnapshot(
      {
        ...context(),
        platform: "darwin",
        ownsHomebrew: true,
        profileConfig: { ...profileConfig, agentLayers: [] },
      },
      async (command, args) => {
        if (command === "brew" && args[0] === "outdated") {
          return result(JSON.stringify({ formulae: [], casks }));
        }

        if (command === "brew" && args[0] === "info") {
          return inventoryAvailable
            ? result(
                JSON.stringify({
                  casks: [
                    { token: "current", bundle_short_version: "2.0", bundle_version: "20" },
                    { token: "outdated", bundle_short_version: "1.5", bundle_version: "15" },
                    {
                      token: "unknown",
                      bundle_short_version: null,
                      bundle_version: null,
                      auto_updates: true,
                    },
                    { token: "compound", bundle_short_version: "2.0", bundle_version: "20" },
                  ],
                }),
              )
            : result("", 1);
        }

        return result("{}");
      },
    );

    const backlog = Schema.decodeUnknownSync(ReconciledBacklog)(
      snapshot.probes.brew_outdated_greedy.value,
    );

    assert.deepEqual(
      backlog.record_lag.map((item) => item.name),
      inventoryAvailable ? ["current", "compound"] : [],
    );
    assert.deepEqual(
      backlog.casks.map((item) => item.name),
      inventoryAvailable ? ["outdated", "unknown"] : casks.map((item) => item.name),
    );
    assert.deepEqual(
      backlog.cask_verification.map((item) => item.status),
      inventoryAvailable
        ? ["record_lag", "pending", "unknown", "record_lag"]
        : ["unknown", "unknown", "unknown", "unknown"],
    );
    assert.equal(snapshot.summary.backlog_count, inventoryAvailable ? 2 : 4);
  });
}

async function pinContext() {
  const root = await mkdtemp(join(tmpdir(), "maintenance-mise-pins-"));
  await mkdir(join(root, "chezmoi/.chezmoitemplates/linux"), { recursive: true });
  await mkdir(join(root, ".config/mise"), { recursive: true });
  await writeFile(join(root, "chezmoi/.chezmoitemplates/mise.toml"), '[tools]\nnode = "24.21.0"\n');
  await writeFile(
    join(root, "chezmoi/.chezmoitemplates/linux/mise.toml"),
    '[tools]\n"github:anthropics/claude-code" = { version = "2.1.292", matching_regex = "^claude-linux-arm64" }\n',
  );
  await writeFile(
    join(root, ".config/mise/config.toml"),
    '[tools]\nnode = "24.21.0"\n"github:anthropics/claude-code" = { version = "2.1.291" }\n',
  );

  return {
    ...context(),
    cwd: join(root, "chezmoi"),
    repoRoot: root,
    home: root,
    env: { HOME: root },
    profileConfig: {
      ...profileConfig,
      agentLayers: [],
      capabilities: { ...profileConfig.capabilities, workstation: false },
    },
  };
}

const pinnedInstall = {
  node: [{ version: "24.21.0", requested_version: "24.21.0", installed: true }],
  "github:anthropics/claude-code": [
    { version: "2.1.291", requested_version: "2.1.291", installed: true },
  ],
};

const claude = "github:anthropics/claude-code";

test("maintenance expects Blood and Recall only on supported Macs", async (t) => {
  const fixture = await pinContext();
  t.onTestFinished(() => rm(fixture.home, { recursive: true, force: true }));
  const templates = join(fixture.repoRoot, "chezmoi/.chezmoitemplates");
  const blood = "github:anomalyco/blood";
  const recall = "github:uinaf/recall";
  const missing = { declared: "0.0.19", configured: null, current: null, installed: false };
  await mkdir(join(templates, "darwin"));
  await writeFile(join(templates, "darwin/mise.toml"), "[tools]\n");
  await writeFile(
    join(templates, "mise.toml"),
    `[tools]\n"${blood}" = "${missing.declared}"\n"${recall}" = "${missing.declared}"\n`,
  );

  for (const arch of ["x64", "arm64"] as const) {
    const snapshot = await collectMaintenanceSnapshot(
      { ...fixture, platform: "darwin", arch },
      async () => result("{}"),
    );

    assert.deepEqual(
      snapshot.probes.mise_convergence.value,
      arch === "arm64" ? { [blood]: missing, [recall]: missing } : {},
    );
  }
});

test("maintenance expects the devbox pins only on devboxes", async (t) => {
  const fixture = await pinContext();
  t.onTestFinished(() => rm(fixture.home, { recursive: true, force: true }));
  const templates = join(fixture.repoRoot, "chezmoi/.chezmoitemplates");
  const opencode = "github:anomalyco/opencode";
  await mkdir(join(templates, "devbox"));
  await writeFile(join(templates, "devbox/mise.toml"), `[tools]\n"${opencode}" = "2.6.7"\n`);

  for (const devbox of [true, false]) {
    const capabilities = { ...fixture.profileConfig.capabilities, devbox };

    const snapshot = await collectMaintenanceSnapshot(
      { ...fixture, profileConfig: { ...fixture.profileConfig, capabilities } },
      async (command, args) =>
        result(command === "mise" && args[0] === "ls" ? JSON.stringify(pinnedInstall) : "{}"),
    );

    const pending = Schema.decodeUnknownSync(Schema.Record(Schema.String, Schema.Unknown))(
      snapshot.probes.mise_convergence.value,
    );

    assert.deepEqual(Object.keys(pending), devbox ? [claude, opencode] : [claude]);
  }
});

for (const scenario of [
  {
    name: "a changed source pin",
    config: undefined,
    template: undefined,
    installed: pinnedInstall,
    outdated: {},
    status: "attention",
    backlog: 1,
    pending: {
      [claude]: { declared: "2.1.292", configured: "2.1.291", current: "2.1.291", installed: true },
    },
  },
  {
    name: "a missing declared installation",
    config: `[tools]\nnode = "24.21.0"\n"${claude}" = "2.1.292"\n`,
    template: undefined,
    installed: {
      ...pinnedInstall,
      [claude]: [{ version: "2.1.292", requested_version: "2.1.292", installed: false }],
    },
    outdated: { [claude]: { current: "2.1.291", latest: "2.1.292" } },
    status: "attention",
    backlog: 1,
    pending: {
      [claude]: {
        declared: "2.1.292",
        configured: "2.1.292",
        current: "2.1.292",
        installed: false,
      },
    },
  },
  {
    name: "converged selectors",
    config: `[tools]\nnode = "24.21.0"\njava = "temurin-25"\n"${claude}" = "2.1.292"\n`,
    template: '[tools]\nnode = "24.21.0"\njava = "temurin-25"\n',
    installed: {
      ...pinnedInstall,
      java: [
        { requested_version: "temurin-25", version: "temurin-25.0.4+101.0.LTS", installed: true },
      ],
      [claude]: [{ requested_version: "2.1.292", version: "2.1.292", installed: true }],
    },
    outdated: {},
    status: "clean",
    backlog: 0,
    pending: {},
  },
]) {
  test(`mise convergence reports ${scenario.name} against source pins`, async (t) => {
    const fixture = await pinContext();
    t.onTestFinished(() => rm(fixture.home, { recursive: true, force: true }));

    if (scenario.config) {
      await writeFile(join(fixture.home, ".config/mise/config.toml"), scenario.config);
    }

    if (scenario.template) {
      await writeFile(
        join(fixture.repoRoot, "chezmoi/.chezmoitemplates/mise.toml"),
        scenario.template,
      );
    }

    const snapshot = await collectMaintenanceSnapshot(fixture, async (command, args, options) => {
      if (command === "mise" && args[0] === "ls") {
        assert.equal(options.cwd, fixture.home);

        return result(JSON.stringify(scenario.installed));
      }

      return result(JSON.stringify(command === "mise" ? scenario.outdated : {}));
    });

    assert.equal(snapshot.summary.status, scenario.status);
    assert.equal(snapshot.summary.backlog_count, scenario.backlog);
    assert.deepEqual(snapshot.probes.mise_convergence.value, scenario.pending);
  });
}

test("unavailable, failed, absent and malformed installed pin inspections remain incomplete", async (t) => {
  const fixture = await pinContext();
  t.onTestFinished(() => rm(fixture.home, { recursive: true, force: true }));

  for (const inspection of [
    { ...result("", 127), error: Object.assign(new Error("missing"), { code: "ENOENT" }) },
    result("", 1),
    result("private malformed inspection"),
    result("{}"),
    result(JSON.stringify({ node: [{ version: 24, installed: true }] })),
  ]) {
    const snapshot = await collectMaintenanceSnapshot(fixture, async (command, args) =>
      command === "mise" && args[0] === "ls" ? inspection : result("{}"),
    );

    assert.equal(snapshot.summary.status, "incomplete");
    assert.notEqual(snapshot.probes.mise_convergence.status, "ok");
    assert.doesNotMatch(
      snapshot.probes.mise_convergence.error ?? "",
      /private malformed inspection/,
    );
  }

  await rm(join(fixture.repoRoot, "chezmoi/.chezmoitemplates/linux/mise.toml"));

  const snapshot = await collectMaintenanceSnapshot(fixture, async () =>
    result(JSON.stringify(pinnedInstall)),
  );

  assert.equal(snapshot.summary.status, "incomplete");
  assert.equal(snapshot.probes.mise_convergence.status, "failed");
});
