import assert from "node:assert/strict";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { Schema } from "effect";
import { test } from "vite-plus/test";

import { HARNESSES, PLUGIN_HARNESSES } from "./harness.ts";
import { writeLayer } from "./layer-fixture.ts";
import { readLayeredPlugins } from "./plugins/catalog.ts";
import { createRuntime } from "./runtime.ts";
import { agentDirectories, FixtureRuntime } from "./runtime-fixture.ts";
import { main } from "./sync.ts";

const fixtureSharedPlugins = [
  { marketplace: "fixture/shared-market", name: "shared-plugin" },
  { marketplace: "fixture/shared-market", name: "second-plugin" },
];

const retired = { marketplace: "fixture/retired-market", name: "retired-plugin" };
const uninstallRetired = "claude plugin uninstall -y retired-plugin@retired-market";

const claudeInstall = [
  "claude plugin marketplace add fixture/shared-market",
  "claude plugin list --json",
  "claude plugin install shared-plugin@shared-market",
  "claude plugin install second-plugin@shared-market",
];

const codexInstall = [
  "codex plugin marketplace add fixture/shared-market",
  "codex plugin list --json",
  "codex plugin add shared-plugin@shared-market",
  "codex plugin add second-plugin@shared-market",
  "codex plugin list --marketplace shared-market --json",
];

const updates = [
  "claude plugin update shared-plugin@shared-market -y",
  "claude plugin update second-plugin@shared-market -y",
  "codex plugin marketplace upgrade shared-market",
];

function codexPlugins(runtime: FixtureRuntime, names: Array<string>) {
  const installed = names.map((name) => ({
    name,
    marketplaceName: "shared-market",
    version: "1.0.0",
    installed: true,
  }));

  const stdout = JSON.stringify({ installed, available: [] });
  runtime.replies.set("codex plugin list --json", { stdout });
  runtime.replies.set("codex plugin list --marketplace shared-market --json", { stdout });
}

function pluginRuntime(repoDir: string, home: string) {
  const runtime = new FixtureRuntime(repoDir, home);
  runtime.allow(...claudeInstall, ...codexInstall);
  runtime.replies.set("claude plugin list --json", { stdout: "[]" });
  runtime.replies.set("codex plugin list --marketplace local-market --json", {
    stdout: '{"installed":[]}',
  });
  codexPlugins(runtime, []);

  return runtime;
}

const LockedPlugins = Schema.fromJsonString(
  Schema.Struct({
    plugins: Schema.Array(
      Schema.Struct({
        marketplaceId: Schema.String,
        name: Schema.String,
        harnesses: Schema.Array(Schema.String),
      }),
    ),
  }),
);

function createFixture() {
  const { repoDir, home } = agentDirectories();
  writeManifest(repoDir, "base", fixtureSharedPlugins);
  writeManifest(repoDir, "personal", [
    { marketplace: "fixture/personal-market", name: "personal-plugin", harnesses: ["claude"] },
  ]);

  return { repoDir, home, runtime: pluginRuntime(repoDir, home) };
}

function writeManifest(repoDir: string, layer: string, plugins: Schema.Json): void {
  writeLayer(repoDir, layer, { plugins });
}

function pluginLockPath(home: string): string {
  return join(home, ".local/state/dotfiles/agents", "plugins.lock.json");
}

function lockPlugin(plugin: {
  marketplace: string;
  name: string;
  harnesses?: ReadonlyArray<string>;
}) {
  return {
    marketplace: plugin.marketplace,
    marketplaceId: plugin.marketplace.split("/")[1],
    name: plugin.name,
    harnesses: plugin.harnesses ?? [...HARNESSES],
  };
}

function writePluginLock(home: string, plugins: Array<Parameters<typeof lockPlugin>[0]>): void {
  writeFileSync(
    pluginLockPath(home),
    JSON.stringify({ version: 1, plugins: plugins.map(lockPlugin) }, null, 2),
  );
}

test("honours an explicit marketplaceId when the marketplace name diverges", () => {
  const { repoDir } = createFixture();
  writeManifest(repoDir, "base", [
    { marketplace: "fixture/dotfiles-marketplace", name: "one", marketplaceId: "renamed" },
  ]);

  assert.equal(readLayeredPlugins(repoDir, "base", ["base"]).plugins[0]?.marketplaceId, "renamed");
});

const INVALID_ENTRY = /expected a marketplace .* and a safe plugin name/;
const HARNESS_SET = /harnesses must be a unique/;

test.each([
  ["a marketplace that is not owner/repo", { marketplace: "fixture", name: "one" }, INVALID_ENTRY],
  ["an unsafe plugin name", { marketplace: "fixture/market", name: "../escape" }, INVALID_ENTRY],
  [
    "an HTTPS marketplace with credentials",
    { marketplace: "https://user:secret@git.fixture.test/m.git", name: "one", marketplaceId: "m" }, // trufflehog:ignore
    INVALID_ENTRY,
  ],
  ["a relative path marketplace", { marketplace: "./market", name: "one" }, INVALID_ENTRY],
  [
    "a Git URL without marketplaceId",
    { marketplace: "https://git.fixture.test/m.git", name: "one" },
    /one needs a marketplaceId because its marketplace is not owner\/repo/,
  ],
  [
    "a repository name that is a reserved marketplaceId",
    { marketplace: "fixture/constructor", name: "one" },
    /one marketplaceId must be a safe name/,
  ],
  ["an unknown harness", { marketplace: "f/m", name: "one", harnesses: ["windsurf"] }, HARNESS_SET],
  [
    "a duplicated harness",
    { marketplace: "f/m", name: "one", harnesses: ["claude", "claude"] },
    HARNESS_SET,
  ],
  ["an empty harness list", { marketplace: "f/m", name: "one", harnesses: [] }, HARNESS_SET],
])("rejects a manifest entry with %s", (_case, entry, message) => {
  const { repoDir } = createFixture();
  writeManifest(repoDir, "base", [entry]);

  assert.throws(() => readLayeredPlugins(repoDir, "base", ["base"]).plugins, message);
});

test.each([
  "https://git.fixture.test/owner/market.git",
  "ssh://git@git.fixture.test/owner/market.git",
  "git@git.fixture.test:owner/market.git",
  "/srv/fixture/market",
])("accepts the marketplace source %s with an explicit marketplaceId", (marketplace) => {
  const { repoDir } = createFixture();
  writeManifest(repoDir, "base", [{ marketplace, marketplaceId: "market", name: "one" }]);

  assert.deepEqual(readLayeredPlugins(repoDir, "base", ["base"]).plugins, [
    { marketplace, marketplaceId: "market", name: "one", harnesses: PLUGIN_HARNESSES },
  ]);
});

function writeLocalPlugins(repoDir: string, plugins: Schema.Json): void {
  writeFileSync(join(repoDir, "agents", "local.json"), JSON.stringify({ plugins }), {
    mode: 0o600,
  });
}

const localPlugin = {
  marketplace: "/srv/fixture/local-market",
  marketplaceId: "local-market",
  name: "local",
};

function allowLocal(runtime: FixtureRuntime, marketplace = localPlugin.marketplace) {
  runtime.allow(
    `claude plugin marketplace add ${marketplace}`,
    `codex plugin marketplace add ${marketplace}`,
    "claude plugin install local@local-market",
    "codex plugin add local@local-market",
  );
}

test("local overlay plugins install after profile layers and skip Codex upgrade for a path", () => {
  const { repoDir, runtime } = createFixture();
  writeLocalPlugins(repoDir, [localPlugin]);
  allowLocal(runtime);
  runtime.allow(...updates, "claude plugin update local@local-market -y");

  assert.equal(main(["--update"], runtime), 0);
  assert.match(runtime.stdout.value, /Plugin layers: base, workstation, local/);
  assert.deepEqual(
    runtime.argsFor("codex").filter((call) => call.includes("local")),
    [
      "plugin marketplace add /srv/fixture/local-market",
      "plugin add local@local-market",
      "plugin list --marketplace local-market --json",
    ],
  );
  assert.ok(runtime.calls.includes("claude plugin install local@local-market"));
});

test("omitting local plugins preserves ownership until this checkout explicitly retires them", () => {
  const { repoDir, home, runtime } = createFixture();
  writeLocalPlugins(repoDir, [localPlugin]);
  allowLocal(runtime);
  assert.equal(main([], runtime), 0);
  assert.equal(main([], runtime), 0);
  const other = pluginRuntime(createFixture().repoDir, home);
  assert.equal(main([], other), 0);
  const lock = Schema.decodeSync(LockedPlugins)(readFileSync(pluginLockPath(home), "utf8"));
  assert.deepEqual(lock.plugins.find((plugin) => plugin.name === "local")?.harnesses, HARNESSES);
  writeFileSync(join(repoDir, "agents/local.json"), '{"skills":[]}');
  assert.equal(main([], pluginRuntime(repoDir, home)), 0);
  assert.equal(main([], other), 0);

  writeLocalPlugins(repoDir, []);
  const retire = pluginRuntime(repoDir, home);
  retire.allow(
    "claude plugin uninstall -y local@local-market",
    "codex plugin remove local@local-market",
  );
  assert.equal(main([], retire), 0);
  assert.ok(retire.calls.includes("claude plugin uninstall -y local@local-market"));
  assert.ok(retire.calls.includes("codex plugin remove local@local-market"));
});

test("installs the base plugins on all available harnesses and initializes ownership without removals", () => {
  const { repoDir, home, runtime } = createFixture();
  assert.deepEqual(
    readLayeredPlugins(repoDir, "base", ["base"]).plugins,
    fixtureSharedPlugins.map((plugin) => ({
      ...plugin,
      marketplaceId: "shared-market",
      harnesses: PLUGIN_HARNESSES,
    })),
  );

  assert.equal(main([], runtime), 0);
  assert.deepEqual(
    runtime.calls.filter((call) => call.startsWith("claude ")),
    claudeInstall,
  );
  assert.deepEqual(
    runtime.calls.filter((call) => call.startsWith("codex ")),
    codexInstall,
  );
  assert.deepEqual(JSON.parse(readFileSync(pluginLockPath(home), "utf8")), {
    version: 1,
    plugins: fixtureSharedPlugins.map(lockPlugin),
  });
  assert.match(
    runtime.stdout.value,
    /Initializing managed plugin lock without removing existing plugins/,
  );
  assert.match(runtime.stdout.value, /Plugin layers: base, workstation/);
  assert.match(runtime.stdout.value, /Done\./);
});

test("refreshes installed plugins and marketplaces on --update", () => {
  const { runtime } = createFixture();
  runtime.allow(...updates);

  assert.equal(main(["--update"], runtime), 0);
  assert.deepEqual(
    runtime.calls.toSorted(),
    [...claudeInstall, ...codexInstall, ...updates].sort(),
  );
});

test("skips refresh commands after their marketplace add or plugin install fails", () => {
  const { repoDir, home, runtime } = createFixture();
  runtime.fail("codex plugin marketplace add fixture/shared-market", "name taken");
  runtime.fail("claude plugin install shared-plugin@shared-market", "install failed");
  const update = "claude plugin update second-plugin@shared-market -y";
  runtime.allow(update);

  assert.equal(main(["--update"], runtime), 1);
  assert.deepEqual(runtime.calls.toSorted(), [...claudeInstall, ...codexInstall, update].sort());

  const addFailed = pluginRuntime(repoDir, home);
  addFailed.fail("claude plugin marketplace add fixture/shared-market", "name taken");
  addFailed.allow("codex plugin marketplace upgrade shared-market");
  assert.equal(main(["--update"], addFailed), 1);
  assert.deepEqual(
    addFailed.calls.filter((call) => call.startsWith("claude ")),
    claudeInstall,
  );
});

test("after partial installation only remove plugins known to be new on that harness", () => {
  const { repoDir, home, runtime: first } = createFixture();
  first.fail("claude plugin install second-plugin@shared-market", "interrupted");
  codexPlugins(first, ["shared-plugin", "second-plugin"]);
  assert.equal(main([], first), 1);
  writeManifest(repoDir, "base", []);
  const retry = new FixtureRuntime(repoDir, home);
  retry.allow("claude plugin uninstall -y shared-plugin@shared-market");
  assert.equal(main([], retry), 0, retry.stderr.value);
  assert.deepEqual(retry.calls, ["claude plugin uninstall -y shared-plugin@shared-market"]);
  const again = new FixtureRuntime(repoDir, home);
  assert.equal(main([], again), 0);
  assert.deepEqual(again.calls, []);
});

test("another checkout retains a local plugin recovered after a failed sync", () => {
  const { repoDir, home, runtime: first } = createFixture();
  writeLocalPlugins(repoDir, [{ marketplace: "fixture/local-market", name: "local" }]);
  allowLocal(first, "fixture/local-market");
  first.fail("codex plugin add local@local-market", "failed");

  assert.equal(main([], first), 1);
  const other = pluginRuntime(createFixture().repoDir, home);
  assert.equal(main([], other), 0, other.stderr.value);
  assert.match(other.stderr.value, /Unconfirmed install: local@local-market:codex/);
  writeLocalPlugins(repoDir, []);
  const retry = pluginRuntime(repoDir, home);
  retry.allow("claude plugin uninstall -y local@local-market");
  assert.equal(main([], retry), 0);
  assert.deepEqual(
    retry.calls.filter((call) => call.includes("local@")),
    ["claude plugin uninstall -y local@local-market"],
  );
});

test("failed inventory never authorizes recovery even when the install succeeds", () => {
  const { repoDir, home, runtime: first } = createFixture();
  first.fail("claude plugin list --json", "offline");
  first.fail("codex plugin add second-plugin@shared-market", "failed");

  assert.equal(main([], first), 1);
  writeManifest(repoDir, "base", []);
  const retry = new FixtureRuntime(repoDir, home);
  retry.allow("codex plugin remove shared-plugin@shared-market");
  assert.equal(main([], retry), 0);
  assert.match(retry.stderr.value, /Unconfirmed install: shared-plugin@shared-market:claude/);
  assert.deepEqual(retry.calls, ["codex plugin remove shared-plugin@shared-market"]);
});

test("does not prune or advance ownership when an install or refresh fails", () => {
  const { repoDir, home } = createFixture();
  const previous = { version: 1, plugins: [...fixtureSharedPlugins, retired].map(lockPlugin) };

  for (const [command, stderr] of [
    ["claude plugin marketplace add fixture/shared-market", "install failed"],
    ["claude plugin update shared-plugin@shared-market -y", "stale cache locked"],
    ["codex plugin marketplace upgrade shared-market", "upgrade failed"],
  ] as const) {
    writePluginLock(home, [...fixtureSharedPlugins, retired]);

    const runtime = pluginRuntime(repoDir, home);
    runtime.allow(...updates);
    runtime.fail(command, stderr);
    assert.equal(main(["--update"], runtime), 1);
    assert.match(runtime.stderr.value, new RegExp(stderr));
    assert.ok(!runtime.calls.some((call) => call.includes("retired-plugin")));
    assert.deepEqual(JSON.parse(readFileSync(pluginLockPath(home), "utf8")), previous);
  }
});

test.each(HARNESSES)(
  "recovers a personal marketplace rename without removing shared installs: %s",
  (harness) => {
    const { repoDir, home, runtime } = createFixture();
    runtime.profile = "devbox personal";
    const old = { marketplace: "fixture/old", name: "private-plugin", harnesses: [harness] };
    writePluginLock(home, [...fixtureSharedPlugins, old, retired]);
    writeManifest(repoDir, "personal", [{ ...old, marketplaceId: "new" }]);
    const install = `${harness} plugin ${harness === "claude" ? "install" : "add"} private-plugin@new`;
    runtime.allow(`${harness} plugin marketplace add fixture/old`);
    runtime.fail(install, "marketplace not found");
    runtime.replies.set("codex plugin list --marketplace new --json", {
      stdout: '{"installed":[],"available":[]}',
    });
    const before = readFileSync(pluginLockPath(home), "utf8");
    assert.equal(main([], runtime), 1);
    assert.match(runtime.stderr.value, /marketplace ID changed from old to new/);
    assert.equal(readFileSync(pluginLockPath(home), "utf8"), before);
    assert.ok(!runtime.calls.some((call) => call.includes("marketplace remove")));

    runtime.allow(install, uninstallRetired, "codex plugin remove retired-plugin@retired-market");
    const remove = `${harness} plugin ${harness === "claude" ? "uninstall -y" : "remove"} private-plugin@old`;
    runtime.allow(remove);

    if (harness === "codex") {
      runtime.replies.set("codex plugin list --marketplace new --json", {
        stdout: JSON.stringify({
          installed: [
            { name: old.name, marketplaceName: "new", version: "1.0.0", installed: true },
          ],
          available: [],
        }),
      });
    }

    assert.equal(main([], runtime), 0, runtime.stderr.value);
    assert.equal(main([], runtime), 0, runtime.stderr.value);
    assert.equal(runtime.calls.filter((call) => call === remove).length, 1);
    assert.ok(!runtime.calls.some((call) => call.includes("marketplace remove")));
    assert.ok(!runtime.calls.some((call) => /(?:uninstall|remove).*@shared-market/.test(call)));
  },
);

test("adds the personal layer only for personal profiles", () => {
  const { runtime } = createFixture();
  runtime.profile = "devbox personal";
  runtime.allow(
    "claude plugin marketplace add fixture/personal-market",
    "claude plugin install personal-plugin@personal-market",
  );

  assert.equal(main(["--profile", "devbox personal"], runtime), 0);
  assert.match(runtime.stdout.value, /Plugin layers: base, devbox, personal/);
  assert.deepEqual(
    runtime.calls.filter((call) => call.includes("personal")),
    [
      "claude plugin marketplace add fixture/personal-market",
      "claude plugin install personal-plugin@personal-market",
    ],
  );
});

test("reports every failing command with a redacted diagnostic", () => {
  const { runtime } = createFixture();
  runtime.fail(
    "claude plugin marketplace add fixture/shared-market",
    "fatal: repository not found\ntoken=stderr-secret",
  );

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /Plugin sync failed with 1 failure:/);
  assert.match(
    runtime.stderr.value,
    /Claude Code: plugin marketplace add fixture\/shared-market \(exit 1\)/,
  );
  assert.match(runtime.stderr.value, /token=\[REDACTED\]/);
  assert.doesNotMatch(runtime.stderr.value, /stderr-secret/);
  assert.doesNotMatch(runtime.stdout.value, /Done\./);
});

test("rejects a conflicting plugin definition across selected layers", () => {
  const { repoDir, runtime } = createFixture();
  writeManifest(repoDir, "personal", [
    { marketplace: "fixture/shared-market", name: "shared-plugin", harnesses: ["claude"] },
  ]);
  runtime.profile = "workstation personal";

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /shared-plugin@shared-market is defined more than once/);
  assert.deepEqual(runtime.calls, []);
});

test("rejects one marketplace registered under different ids across layers", () => {
  const { repoDir, runtime } = createFixture();
  writeManifest(repoDir, "personal", [
    { marketplace: "fixture/shared-market", marketplaceId: "other-id", name: "third-plugin" },
  ]);
  runtime.profile = "workstation personal";

  assert.equal(main([], runtime), 1);
  assert.match(
    runtime.stderr.value,
    /fixture\/shared-market is registered as both shared-market and other-id/,
  );
  assert.deepEqual(runtime.calls, []);
});

test("collapses an identical plugin selected by more than one layer", () => {
  const { repoDir, runtime } = createFixture();
  writeManifest(repoDir, "personal", fixtureSharedPlugins);
  runtime.profile = "workstation personal";

  assert.equal(main([], runtime), 0);

  const installs = runtime.argsFor("claude").filter((call) => call.startsWith("plugin install"));

  assert.deepEqual(installs, [
    "plugin install shared-plugin@shared-market",
    "plugin install second-plugin@shared-market",
  ]);
});

test("prunes dropped plugins on present harnesses and defers absent ones until their CLI returns", () => {
  const { repoDir, home, runtime: withoutCodex } = createFixture();
  writePluginLock(home, [fixtureSharedPlugins[0], retired]);
  withoutCodex.allow(uninstallRetired);
  withoutCodex.installedCommands.delete("codex");
  assert.equal(main([], withoutCodex), 0);
  assert.deepEqual(
    withoutCodex.calls.filter((call) => call.includes("uninstall")),
    [uninstallRetired],
  );
  assert.deepEqual(withoutCodex.argsFor("codex"), []);
  assert.match(withoutCodex.stdout.value, /Skipping Codex plugins: 'codex' is not installed/);
  assert.match(
    withoutCodex.stdout.value,
    /Skipping Codex plugin removal: 'codex' is not installed/,
  );
  assert.deepEqual(JSON.parse(readFileSync(pluginLockPath(home), "utf8")), {
    version: 1,
    plugins: [
      lockPlugin(fixtureSharedPlugins[0]),
      lockPlugin({ ...fixtureSharedPlugins[1], harnesses: ["claude"] }),
      lockPlugin({ ...retired, harnesses: ["codex"] }),
    ],
  });

  const withCodex = pluginRuntime(repoDir, home);
  const remove = "codex plugin remove retired-plugin@retired-market";
  withCodex.allow(remove);
  assert.equal(main([], withCodex), 0);
  assert.deepEqual(
    withCodex.calls.filter((call) => call.includes("retired")),
    [remove],
  );
  assert.deepEqual(JSON.parse(readFileSync(pluginLockPath(home), "utf8")), {
    version: 1,
    plugins: fixtureSharedPlugins.map(lockPlugin),
  });
});

test("does not advance ownership when a managed removal fails", () => {
  const { home, runtime } = createFixture();
  const previous = { version: 1, plugins: [...fixtureSharedPlugins, retired].map(lockPlugin) };
  writePluginLock(home, [...fixtureSharedPlugins, retired]);
  runtime.fail(uninstallRetired, "remove failed");
  runtime.allow("codex plugin remove retired-plugin@retired-market");

  assert.equal(main([], runtime), 1);
  assert.ok(runtime.calls.includes(uninstallRetired));
  assert.deepEqual(JSON.parse(readFileSync(pluginLockPath(home), "utf8")), previous);
  assert.match(runtime.stderr.value, /Plugin sync failed with 1 failure:/);
});

test.each([
  [
    "with its marketplace present",
    '✘ Failed to uninstall plugin "retired-plugin@retired-market": Plugin "retired-plugin@retired-market" not found in installed plugins',
  ],
  [
    "after its marketplace was removed",
    'Plugin "retired-plugin@retired-market" is not installed in user scope. Use --scope to specify the correct scope.',
  ],
])("drops a stale plugin Claude has already uninstalled %s from ownership", (_case, stderr) => {
  const { home, runtime } = createFixture();
  writePluginLock(home, [...fixtureSharedPlugins, retired]);
  runtime.fail(uninstallRetired, stderr);
  runtime.allow("codex plugin remove retired-plugin@retired-market");

  assert.equal(main([], runtime), 0);
  assert.match(
    runtime.stdout.value,
    /Claude Code: retired-plugin@retired-market is already uninstalled/,
  );
  assert.deepEqual(JSON.parse(readFileSync(pluginLockPath(home), "utf8")), {
    version: 1,
    plugins: fixtureSharedPlugins.map(lockPlugin),
  });
});

test.each([
  [
    "an unsafe plugin name",
    {
      marketplace: "fixture/market",
      marketplaceId: "market",
      name: "../escape",
      harnesses: ["claude"],
    },
  ],
  [
    "no explicit harness membership",
    { marketplace: "fixture/shared-market", marketplaceId: "shared-market", name: "shared-plugin" },
  ],
])("rejects an ownership lock entry with %s before changing plugins", (_case, entry) => {
  const { home, runtime } = createFixture();
  writeFileSync(pluginLockPath(home), JSON.stringify({ version: 1, plugins: [entry] }));

  assert.equal(main([], runtime), 1);
  assert.match(
    runtime.stderr.value,
    /Invalid managed plugin lock.*expected explicit marketplace, marketplaceId, name, and harnesses/,
  );
  assert.deepEqual(runtime.calls, []);
});

test("a stalled inventory has a deadline even if the process ignores termination", () => {
  const result = createRuntime().run(
    process.execPath,
    ["-e", "process.on('SIGTERM', () => {}); setTimeout(() => {}, 1500)"],
    { timeout: 300 },
  );

  assert.equal(result.status, 124);
  assert.match(result.stderr, /timed out after 300ms/);
});

test("builds Codex rules only from plugins selected for Codex", () => {
  const { repoDir, home, runtime } = createFixture();
  writeManifest(repoDir, "base", [
    { marketplace: "fixture/shared-market", name: "shared-plugin", harnesses: ["codex"] },
    { marketplace: "fixture/shared-market", name: "second-plugin", harnesses: ["claude"] },
  ]);

  for (const name of ["shared-plugin", "second-plugin"]) {
    const rules = join(home, ".codex/plugins/cache/shared-market", name, "1.0.0/rules");
    mkdirSync(rules, { recursive: true });
    writeFileSync(join(rules, "rule.md"), `## ${name}\n`);
  }

  codexPlugins(runtime, ["shared-plugin", "second-plugin"]);
  assert.equal(main([], runtime), 0, runtime.stderr.value);
  assert.equal(readFileSync(join(home, ".codex/AGENTS.md"), "utf8"), "## shared-plugin\n");
});

test("keeps existing Codex rules when a later marketplace cannot be listed", () => {
  const { repoDir, home, runtime } = createFixture();
  writeManifest(repoDir, "base", [
    { marketplace: "fixture/shared-market", name: "shared-plugin", harnesses: ["codex"] },
    { marketplace: "fixture/other-market", name: "other-plugin", harnesses: ["codex"] },
  ]);
  const target = join(home, ".codex/AGENTS.md");
  mkdirSync(join(home, ".codex"), { recursive: true });
  writeFileSync(target, "existing rules\n");

  runtime.allow(
    "codex plugin marketplace add fixture/other-market",
    "codex plugin add other-plugin@other-market",
  );
  runtime.fail("codex plugin list --marketplace other-market --json", "unavailable");
  codexPlugins(runtime, ["shared-plugin"]);

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /other-market --json.*unavailable/s);
  assert.equal(readFileSync(target, "utf8"), "existing rules\n");
});

test("another harness's failure does not block OpenCode", () => {
  const { repoDir, home, runtime } = createFixture();
  writeManifest(repoDir, "base", [
    { marketplace: "fixture/shared-market", name: "shared-plugin", harnesses: ["codex"] },
  ]);

  runtime.fail("codex plugin add shared-plugin@shared-market", "install failed");
  runtime.installedCommands.add("opencode");

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /install failed/);
  assert.ok(existsSync(join(home, ".config/opencode/opencode.jsonc")));
  assert.equal(existsSync(pluginLockPath(home)), false);
});

test("an OpenCode failure is reported and does not advance ownership", () => {
  const { home, runtime } = createFixture();
  runtime.installedCommands.add("opencode");

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /OpenCode configuration\n.*missing marketplace checkout/);
  assert.equal(existsSync(pluginLockPath(home)), false);
});
