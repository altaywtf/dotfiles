import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { afterEach, test } from "vite-plus/test";

import { readProfileModel } from "../profiles/model.ts";
import { HARNESSES } from "./harness.ts";
import { PLUGIN_HARNESSES, main, pluginRef, readLayeredPlugins, readPlugins } from "./plugins.ts";
import { createRuntime, type Runtime } from "./runtime.ts";
import { Schema } from "effect";

const repoRoot = resolve(import.meta.dirname, "..");
const profileModel = readProfileModel(join(repoRoot, "chezmoi/.chezmoidata/profiles.json"));

type CommandCall = {
  command: string;
  args: ReadonlyArray<string>;
};

type FixtureFailure = {
  stderr: string;
  stdout: string;
};

type FixtureOptions = {
  failures?: ReadonlyMap<string, FixtureFailure>;
  profile?: string;
};

type FakeResult = { status: number; stdout: string; stderr: string };

class BufferWriter {
  value = "";

  write(message: string): void {
    this.value += message;
  }
}

class FixtureRuntime implements Runtime {
  readonly env: NodeJS.ProcessEnv;
  readonly stdout = new BufferWriter();
  readonly stderr = new BufferWriter();
  readonly calls: Array<CommandCall> = [];
  readonly installedCommands = new Set(["claude", "codex"]);
  agyPlugins: Array<string> = [];
  codexPlugins: Array<string> = [];
  readonly failures: ReadonlyMap<string, FixtureFailure>;
  readonly profile: string;
  readonly repoDir: string;

  constructor(repoDir: string, home: string, options: FixtureOptions = {}) {
    this.repoDir = repoDir;
    this.failures = options.failures ?? new Map();
    this.profile = options.profile ?? "workstation";
    this.env = { HOME: home };
  }

  commandExists(command: string): boolean {
    return this.installedCommands.has(command);
  }

  run(command: string, args: ReadonlyArray<string>): FakeResult {
    this.calls.push({ command, args });

    if (command.endsWith("/resolve-profile.ts")) {
      const expectedFlag = args.indexOf("--expected");
      const expected = expectedFlag >= 0 ? args[expectedFlag + 1] : undefined;

      if (expected !== undefined && expected !== this.profile) {
        return { status: 3, stdout: "", stderr: "profile mismatch" };
      }

      if (!Object.hasOwn(profileModel.profiles, this.profile)) {
        return { status: 3, stdout: "", stderr: "unknown profile" };
      }

      return { status: 0, stdout: `${this.profile}\n`, stderr: "" };
    }

    const diagnostic = this.failures.get(`${command} ${args.join(" ")}`);

    if (diagnostic !== undefined) {
      return { status: 1, stdout: diagnostic.stdout, stderr: diagnostic.stderr };
    }

    if (command === "git" && args[0] === "clone") {
      writeFixtureMarketplace(args.at(-1) ?? "");
    }

    if (
      command === "codex" &&
      args[0] === "plugin" &&
      args[1] === "list" &&
      args[2] === "--marketplace"
    ) {
      return {
        status: 0,
        stdout: JSON.stringify({
          available: [],
          installed: this.codexPlugins.map((name) => ({
            name,
            marketplaceName: args[3],
            version: "1.0.0",
            installed: true,
          })),
        }),
        stderr: "",
      };
    }

    if (command === "agy" && args.join(" ") === "plugin list --json") {
      return {
        status: 0,
        stdout: JSON.stringify(this.agyPlugins.map((name) => ({ name }))),
        stderr: "",
      };
    }

    return { status: 0, stdout: "", stderr: "" };
  }
}

const temporaryDirectories: Array<string> = [];

function writeFixtureMarketplace(checkout: string): void {
  const names = ["shared-plugin", "second-plugin"];
  mkdirSync(join(checkout, ".git"), { recursive: true });
  mkdirSync(join(checkout, ".claude-plugin"), { recursive: true });
  writeFileSync(
    join(checkout, ".claude-plugin", "marketplace.json"),
    JSON.stringify({
      plugins: names.map((name) => ({ name, source: `./plugins/${name}` })),
    }),
  );

  for (const name of names) {
    const root = join(checkout, "plugins", name);
    mkdirSync(join(root, ".claude-plugin"), { recursive: true });
    mkdirSync(join(root, ".git"), { recursive: true });
    mkdirSync(join(root, "skills", "probe"), { recursive: true });
    writeFileSync(join(root, ".claude-plugin", "plugin.json"), JSON.stringify({ name }));
    writeFileSync(join(root, "skills", "probe", "SKILL.md"), `# ${name}\n`);
  }
}

const fixtureSharedPlugins = [
  { marketplace: "fixture/shared-market", name: "shared-plugin" },
  { marketplace: "fixture/shared-market", name: "second-plugin" },
];

const fixturePersonalPlugins = [
  { marketplace: "fixture/personal-market", name: "personal-plugin", harnesses: ["claude"] },
];

afterEach(() => {
  for (const path of temporaryDirectories.splice(0)) {
    rmSync(path, { force: true, recursive: true });
  }
});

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

type Fixture = { repoDir: string; home: string };

function createFixture(): Fixture {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-agents-plugins-"));
  temporaryDirectories.push(root);
  const repoDir = join(root, "repo");
  const home = join(root, "home");

  mkdirSync(join(repoDir, "agents", "plugins"), { recursive: true });
  mkdirSync(join(repoDir, "chezmoi", ".chezmoidata"), { recursive: true });
  mkdirSync(home, { recursive: true });
  mkdirSync(join(home, ".local/state/dotfiles/agents"), { recursive: true });
  writeFileSync(
    join(repoDir, "chezmoi", ".chezmoidata", "profiles.json"),
    readFileSync(join(repoRoot, "chezmoi", ".chezmoidata", "profiles.json")),
  );
  writeManifest(repoDir, "developer", fixtureSharedPlugins);
  writeManifest(repoDir, "workstation", []);
  writeManifest(repoDir, "devbox", []);
  writeManifest(repoDir, "personal", fixturePersonalPlugins);

  return { repoDir, home };
}

function writeManifest(repoDir: string, layer: string, plugins: Schema.Json): void {
  writeFileSync(
    join(repoDir, "agents", "plugins", `${layer}.json`),
    JSON.stringify({ plugins }, null, 2),
  );
}

function manifestPath(repoDir: string, layer: string): string {
  return join(repoDir, "agents", "plugins", `${layer}.json`);
}

function harnessCalls(runtime: FixtureRuntime, binary: string): Array<string> {
  return runtime.calls.filter((call) => call.command === binary).map((call) => call.args.join(" "));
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
  mkdirSync(dirname(pluginLockPath(home)), { recursive: true });
  writeFileSync(
    pluginLockPath(home),
    JSON.stringify({ version: 1, plugins: plugins.map(lockPlugin) }, null, 2),
  );
}

test("defaults a manifest entry to every harness and derives the marketplace id", () => {
  const { repoDir } = createFixture();
  const plugins = readPlugins(manifestPath(repoDir, "developer"));
  const first = plugins[0];

  assert.ok(first !== undefined);
  assert.deepEqual(first.harnesses, PLUGIN_HARNESSES);
  assert.equal(first.marketplaceId, "shared-market");
  assert.equal(pluginRef(first), "shared-plugin@shared-market");
});

test("honours an explicit marketplaceId when the marketplace name diverges", () => {
  const { repoDir } = createFixture();
  writeManifest(repoDir, "developer", [
    { marketplace: "fixture/dotfiles-marketplace", name: "one", marketplaceId: "renamed" },
  ]);

  assert.equal(readPlugins(manifestPath(repoDir, "developer"))[0]?.marketplaceId, "renamed");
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
  writeManifest(repoDir, "developer", [entry]);

  assert.throws(() => readPlugins(manifestPath(repoDir, "developer")), message);
});

test.each([
  "https://git.fixture.test/owner/market.git",
  "ssh://git@git.fixture.test/owner/market.git",
  "git@git.fixture.test:owner/market.git",
  "/srv/fixture/market",
])("accepts the marketplace source %s with an explicit marketplaceId", (marketplace) => {
  const { repoDir } = createFixture();
  writeManifest(repoDir, "developer", [{ marketplace, marketplaceId: "market", name: "one" }]);

  assert.deepEqual(readPlugins(manifestPath(repoDir, "developer")), [
    { marketplace, marketplaceId: "market", name: "one", harnesses: PLUGIN_HARNESSES },
  ]);
});

function writeLocalPlugins(repoDir: string, plugins: Schema.Json): void {
  writeFileSync(join(repoDir, "agents", "local.json"), JSON.stringify({ plugins }), {
    mode: 0o600,
  });
}

test("local overlay plugins install after profile layers and skip Codex upgrade for a path", () => {
  const { repoDir, home } = createFixture();
  writeLocalPlugins(repoDir, [
    { marketplace: "/srv/fixture/local-market", marketplaceId: "local-market", name: "local" },
  ]);
  const runtime = new FixtureRuntime(repoDir, home);

  assert.equal(main(["--update"], runtime), 0);
  assert.match(runtime.stdout.value, /Plugin layers: developer, workstation, local/);
  assert.deepEqual(
    harnessCalls(runtime, "codex").filter((call) => call.includes("local")),
    [
      "plugin marketplace add /srv/fixture/local-market",
      "plugin add local@local-market",
      "plugin list --marketplace local-market --json",
    ],
  );
  assert.ok(harnessCalls(runtime, "claude").includes("plugin install local@local-market"));
});

test("another checkout without the overlay keeps overlay-owned plugins", () => {
  const { repoDir, home } = createFixture();
  writeLocalPlugins(repoDir, [
    { marketplace: "/srv/fixture/local-market", marketplaceId: "local-market", name: "local" },
  ]);
  assert.equal(main([], new FixtureRuntime(repoDir, home)), 0);
  assert.equal(main([], new FixtureRuntime(repoDir, home)), 0);

  const other = new FixtureRuntime(createFixture().repoDir, home);
  assert.equal(main([], other), 0);
  assert.equal(
    harnessCalls(other, "claude").some((call) => call.includes("uninstall -y local@local-market")),
    false,
  );
  const lock = Schema.decodeSync(LockedPlugins)(readFileSync(pluginLockPath(home), "utf8"));
  assert.ok(lock.plugins.some((plugin) => plugin.name === "local"));
});

test("dropping a plugin from this checkout's overlay uninstalls it", () => {
  const { repoDir, home } = createFixture();
  writeLocalPlugins(repoDir, [
    { marketplace: "/srv/fixture/local-market", marketplaceId: "local-market", name: "local" },
  ]);
  assert.equal(main([], new FixtureRuntime(repoDir, home)), 0);
  assert.equal(main([], new FixtureRuntime(repoDir, home)), 0);

  writeLocalPlugins(repoDir, []);
  const runtime = new FixtureRuntime(repoDir, home);
  assert.equal(main([], runtime), 0);
  assert.ok(harnessCalls(runtime, "claude").includes("plugin uninstall -y local@local-market"));
  assert.ok(harnessCalls(runtime, "codex").includes("plugin remove local@local-market"));
});

test("applies the developer layer across every installed harness", () => {
  const { repoDir, home } = createFixture();
  const runtime = new FixtureRuntime(repoDir, home);

  assert.equal(main([], runtime), 0);
  assert.deepEqual(harnessCalls(runtime, "claude"), [
    "plugin marketplace add fixture/shared-market",
    "plugin install shared-plugin@shared-market",
    "plugin install second-plugin@shared-market",
  ]);
  assert.deepEqual(harnessCalls(runtime, "codex"), [
    "plugin marketplace add fixture/shared-market",
    "plugin add shared-plugin@shared-market",
    "plugin add second-plugin@shared-market",
    "plugin list --marketplace shared-market --json",
  ]);
  assert.match(runtime.stdout.value, /Plugin layers: developer/);
  assert.match(runtime.stdout.value, /Done\./);
});

test("refreshes installed plugins and marketplaces on --update", () => {
  const { repoDir, home } = createFixture();
  const runtime = new FixtureRuntime(repoDir, home);

  assert.equal(main(["--update"], runtime), 0);
  assert.deepEqual(harnessCalls(runtime, "claude"), [
    "plugin marketplace add fixture/shared-market",
    "plugin install shared-plugin@shared-market",
    "plugin install second-plugin@shared-market",
    "plugin update shared-plugin@shared-market -y",
    "plugin update second-plugin@shared-market -y",
  ]);
  assert.deepEqual(harnessCalls(runtime, "codex"), [
    "plugin marketplace add fixture/shared-market",
    "plugin marketplace upgrade shared-market",
    "plugin add shared-plugin@shared-market",
    "plugin add second-plugin@shared-market",
    "plugin list --marketplace shared-market --json",
  ]);
});

test("skips refresh commands after their marketplace add or plugin install fails", () => {
  const { repoDir, home } = createFixture();

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([
      ["codex plugin marketplace add fixture/shared-market", { stdout: "", stderr: "name taken" }],
      [
        "claude plugin install shared-plugin@shared-market",
        { stdout: "", stderr: "install failed" },
      ],
    ]),
  });

  assert.equal(main(["--update"], runtime), 1);
  assert.deepEqual(harnessCalls(runtime, "codex"), [
    "plugin marketplace add fixture/shared-market",
    "plugin add shared-plugin@shared-market",
    "plugin add second-plugin@shared-market",
    "plugin list --marketplace shared-market --json",
  ]);
  assert.deepEqual(harnessCalls(runtime, "claude"), [
    "plugin marketplace add fixture/shared-market",
    "plugin install shared-plugin@shared-market",
    "plugin install second-plugin@shared-market",
    "plugin update second-plugin@shared-market -y",
  ]);

  const addFailed = new FixtureRuntime(repoDir, home, {
    failures: new Map([
      ["claude plugin marketplace add fixture/shared-market", { stdout: "", stderr: "name taken" }],
    ]),
  });

  assert.equal(main(["--update"], addFailed), 1);
  assert.deepEqual(harnessCalls(addFailed, "claude"), [
    "plugin marketplace add fixture/shared-market",
    "plugin install shared-plugin@shared-market",
    "plugin install second-plugin@shared-market",
  ]);
});

test("does not prune or advance ownership when an install or refresh fails", () => {
  const { repoDir, home } = createFixture();
  const retired = { marketplace: "fixture/retired-market", name: "retired-plugin" };
  const previous = { version: 1, plugins: [...fixtureSharedPlugins, retired].map(lockPlugin) };

  for (const [command, stderr] of [
    ["claude plugin marketplace add fixture/shared-market", "install failed"],
    ["claude plugin update shared-plugin@shared-market -y", "stale cache locked"],
    ["codex plugin marketplace upgrade shared-market", "upgrade failed"],
  ] as const) {
    writePluginLock(home, [...fixtureSharedPlugins, retired]);

    const runtime = new FixtureRuntime(repoDir, home, {
      failures: new Map([[command, { stdout: "", stderr }]]),
    });

    assert.equal(main(["--update"], runtime), 1);
    assert.equal(
      harnessCalls(runtime, "claude").some((call) => call.includes("uninstall")),
      false,
    );
    assert.deepEqual(JSON.parse(readFileSync(pluginLockPath(home), "utf8")), previous);
  }
});

test("adds the personal layer only for personal profiles", () => {
  const { repoDir, home } = createFixture();
  const runtime = new FixtureRuntime(repoDir, home, { profile: "personal-devbox" });

  assert.equal(main(["--profile", "personal-devbox"], runtime), 0);
  assert.match(runtime.stdout.value, /Plugin layers: developer, devbox, personal/);
  assert.ok(
    harnessCalls(runtime, "claude").includes("plugin install personal-plugin@personal-market"),
  );
  assert.ok(
    harnessCalls(runtime, "claude").includes("plugin marketplace add fixture/personal-market"),
  );
  assert.equal(
    harnessCalls(runtime, "codex").some((call) => call.includes("personal-plugin")),
    false,
  );
});

test("reports every failing command with a redacted diagnostic", () => {
  const { repoDir, home } = createFixture();

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([
      [
        "claude plugin marketplace add fixture/shared-market",
        { stdout: "", stderr: "fatal: repository not found\ntoken=stderr-secret" },
      ],
    ]),
  });

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /Plugin sync failed for 1 failure:/);
  assert.match(
    runtime.stderr.value,
    /Claude Code: plugin marketplace add fixture\/shared-market \(exit 1\)/,
  );
  assert.match(runtime.stderr.value, /token=\[REDACTED\]/);
  assert.doesNotMatch(runtime.stderr.value, /stderr-secret/);
  assert.doesNotMatch(runtime.stdout.value, /Done\./);
});

test("rejects a conflicting plugin definition across selected layers", () => {
  const { repoDir, home } = createFixture();
  writeManifest(repoDir, "personal", [
    { marketplace: "fixture/shared-market", name: "shared-plugin", harnesses: ["claude"] },
  ]);
  const runtime = new FixtureRuntime(repoDir, home, { profile: "personal-workstation" });

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /shared-plugin@shared-market is defined more than once/);
  assert.equal(harnessCalls(runtime, "claude").length, 0);
});

test("rejects one marketplace registered under different ids across layers", () => {
  const { repoDir, home } = createFixture();
  writeManifest(repoDir, "personal", [
    { marketplace: "fixture/shared-market", marketplaceId: "other-id", name: "third-plugin" },
  ]);
  const runtime = new FixtureRuntime(repoDir, home, { profile: "personal-workstation" });

  assert.equal(main([], runtime), 1);
  assert.match(
    runtime.stderr.value,
    /fixture\/shared-market is registered as both shared-market and other-id/,
  );
  assert.equal(harnessCalls(runtime, "claude").length, 0);
});

test("collapses an identical plugin selected by more than one layer", () => {
  const { repoDir, home } = createFixture();
  writeManifest(repoDir, "personal", fixtureSharedPlugins);
  const runtime = new FixtureRuntime(repoDir, home, { profile: "personal-workstation" });

  assert.equal(main([], runtime), 0);

  const installs = harnessCalls(runtime, "claude").filter((call) =>
    call.startsWith("plugin install"),
  );

  assert.deepEqual(installs, [
    "plugin install shared-plugin@shared-market",
    "plugin install second-plugin@shared-market",
  ]);
});

test("refuses an unknown profile before touching a harness", () => {
  const { repoDir, home } = createFixture();
  const runtime = new FixtureRuntime(repoDir, home, { profile: "unsupported" });

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /Plugin sync failed: Profile resolution failed/);
  assert.equal(runtime.calls.length, 1);
});

test("prints help without applying", () => {
  const { repoDir, home } = createFixture();
  const helped = new FixtureRuntime(repoDir, home);
  assert.equal(main(["--help"], helped), 0);
  assert.match(
    helped.stdout.value,
    /Usage: \.\/agents\/plugins\.ts \[--profile PROFILE\] \[--update\]/,
  );
  assert.equal(helped.calls.length, 0);
});

test("every real plugin manifest parses", () => {
  for (const layer of ["developer", "workstation", "devbox", "personal"]) {
    readPlugins(join(repoRoot, `agents/plugins/${layer}.json`));
  }
});

test("initializes a missing ownership lock without removing unowned plugins", () => {
  const { repoDir, home } = createFixture();
  const runtime = new FixtureRuntime(repoDir, home);

  assert.equal(main([], runtime), 0);
  assert.equal(
    harnessCalls(runtime, "claude").some((call) => call.includes("uninstall")),
    false,
  );
  assert.deepEqual(JSON.parse(readFileSync(pluginLockPath(home), "utf8")), {
    version: 1,
    plugins: readLayeredPlugins(repoDir, "workstation", ["developer", "workstation"]).plugins.map(
      (plugin) => ({ ...plugin, harnesses: HARNESSES }),
    ),
  });
  assert.match(
    runtime.stdout.value,
    /Initializing managed plugins lock without removing existing plugins/,
  );
});

test("prunes dropped plugins on present harnesses and defers absent ones until their CLI returns", () => {
  const { repoDir, home } = createFixture();
  writePluginLock(home, [
    { marketplace: "fixture/shared-market", name: "shared-plugin" },
    { marketplace: "fixture/retired-market", name: "retired-plugin" },
  ]);

  const removals = (runtime: FixtureRuntime, binary: string) =>
    harnessCalls(runtime, binary).filter((call) => /^plugin (uninstall|remove) /.test(call));

  const lockedHarnesses = () =>
    Object.fromEntries(
      Schema.decodeSync(LockedPlugins)(readFileSync(pluginLockPath(home), "utf8")).plugins.map(
        (plugin) => [`${plugin.name}@${plugin.marketplaceId}`, [...plugin.harnesses].sort()],
      ),
    );

  const withoutCodex = new FixtureRuntime(repoDir, home);
  withoutCodex.installedCommands.delete("codex");
  assert.equal(main([], withoutCodex), 0);
  assert.deepEqual(removals(withoutCodex, "claude"), [
    "plugin uninstall -y retired-plugin@retired-market",
  ]);
  assert.deepEqual(harnessCalls(withoutCodex, "codex"), []);
  assert.match(withoutCodex.stdout.value, /Skipping Codex plugins: 'codex' is not installed/);
  assert.match(
    withoutCodex.stdout.value,
    /Skipping Codex plugin removal: 'codex' is not installed/,
  );
  assert.deepEqual(lockedHarnesses(), {
    "shared-plugin@shared-market": ["claude", "codex"],
    "second-plugin@shared-market": ["claude"],
    "retired-plugin@retired-market": ["codex"],
  });

  const withCodex = new FixtureRuntime(repoDir, home);
  assert.equal(main([], withCodex), 0);
  assert.deepEqual(removals(withCodex, "claude"), []);
  assert.deepEqual(removals(withCodex, "codex"), ["plugin remove retired-plugin@retired-market"]);
  assert.deepEqual(lockedHarnesses(), {
    "shared-plugin@shared-market": ["claude", "codex"],
    "second-plugin@shared-market": ["claude", "codex"],
  });
});

test("does not advance ownership when a managed removal fails", () => {
  const { repoDir, home } = createFixture();
  const retired = { marketplace: "fixture/retired-market", name: "retired-plugin" };
  const previous = { version: 1, plugins: [...fixtureSharedPlugins, retired].map(lockPlugin) };
  writePluginLock(home, [...fixtureSharedPlugins, retired]);

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([
      [
        "claude plugin uninstall -y retired-plugin@retired-market",
        { stdout: "", stderr: "remove failed" },
      ],
    ]),
  });

  assert.equal(main([], runtime), 1);
  assert.ok(
    harnessCalls(runtime, "claude").includes("plugin uninstall -y retired-plugin@retired-market"),
  );
  assert.deepEqual(JSON.parse(readFileSync(pluginLockPath(home), "utf8")), previous);
  assert.match(runtime.stderr.value, /Plugin sync failed for 1 failure:/);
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
  const { repoDir, home } = createFixture();
  const retired = { marketplace: "fixture/retired-market", name: "retired-plugin" };
  writePluginLock(home, [...fixtureSharedPlugins, retired]);

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([
      [
        "claude plugin uninstall -y retired-plugin@retired-market",
        {
          stdout: "",
          stderr,
        },
      ],
    ]),
  });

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
  const { repoDir, home } = createFixture();
  writeFileSync(pluginLockPath(home), JSON.stringify({ version: 1, plugins: [entry] }));
  const runtime = new FixtureRuntime(repoDir, home);

  assert.equal(main([], runtime), 1);
  assert.match(
    runtime.stderr.value,
    /Invalid managed plugins lock.*expected explicit marketplace, marketplaceId, name, and harnesses/,
  );
  assert.equal(harnessCalls(runtime, "claude").length, 0);
});

test("the executable TypeScript entrypoint runs the CLI", () => {
  const scriptPath = join(import.meta.dirname, "plugins.ts");
  const result = spawnSync(scriptPath, ["unexpected"], { encoding: "utf8" });

  assert.equal(result.status, 2);
  assert.match(result.stderr, /Usage: \.\/agents\/plugins\.ts \[--profile PROFILE\] \[--update\]/);
  assert.match(result.stderr, /Unknown argument: unexpected/);
});

function grokBuildRuntime(repoDir: string, home: string): FixtureRuntime {
  const runtime = new FixtureRuntime(repoDir, home);
  runtime.installedCommands.add("grok");
  runtime.installedCommands.add("grok-build");

  return runtime;
}

function appPluginDir(home: string, name: string): string {
  return join(home, ".cursor", "plugins", "local", name);
}

test("a stalled inventory has a deadline even if the process ignores termination", () => {
  const result = createRuntime().run(
    process.execPath,
    ["-e", "process.on('SIGTERM', () => {}); setTimeout(() => {}, 1500)"],
    { timeout: 300 },
  );

  assert.equal(result.status, 124);
  assert.match(result.stderr, /timed out after 300ms/);
});

test("a marketplace move replaces name-only installs even when the harness returns later", () => {
  for (const absent of [false, true]) {
    const { repoDir, home } = createFixture();
    const name = "shared-plugin";
    const harnesses = ["grok-build", "antigravity", "claude"];
    writePluginLock(home, [{ name, marketplace: "fixture/old", harnesses }]);
    writeManifest(repoDir, "developer", [
      { name, marketplace: "fixture/shared-market", harnesses },
    ]);
    const cache = join(home, ".cursor/plugins/cache/old", name, "abc");
    mkdirSync(cache, { recursive: true });
    writeFileSync(join(cache, ".cache-complete"), "");
    const dir = appPluginDir(home, name);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, "old"), "old");

    if (absent) {
      assert.equal(main([], new FixtureRuntime(repoDir, home)), 0);
      assert.ok(existsSync(join(dir, "old")));
    }

    const runtime = grokBuildRuntime(repoDir, home);
    runtime.installedCommands.add("agy");
    runtime.agyPlugins = [name];
    assert.equal(main([], runtime), 0, runtime.stderr.value);
    assert.ok(existsSync(join(dir, "skills/probe/SKILL.md")));
    assert.ok(!existsSync(join(dir, "old")));
    assert.deepEqual(harnessCalls(runtime, "agy"), [
      "plugin list --json",
      "plugin install https://github.com/fixture/shared-market",
    ]);
    assert.equal(
      harnessCalls(runtime, "claude").includes("plugin uninstall -y shared-plugin@old"),
      !absent,
    );
    assert.doesNotMatch(readFileSync(pluginLockPath(home), "utf8"), /fixture\/old/);
  }
});

test("reverting after a partial migration restores the original source on retry", () => {
  const { repoDir, home } = createFixture();
  const name = "shared-plugin";
  const harnesses = ["grok-build", "antigravity", "claude"];
  const original = { name, marketplace: "fixture/old", harnesses };
  writePluginLock(home, [original]);
  writeManifest(repoDir, "developer", [{ ...original, marketplace: "fixture/new" }]);

  const first = new FixtureRuntime(repoDir, home, {
    failures: new Map([
      ["claude plugin uninstall -y shared-plugin@old", { stdout: "", stderr: "offline" }],
    ]),
  });

  first.installedCommands.add("grok-build");
  first.installedCommands.add("agy");
  first.agyPlugins = [name];
  assert.equal(main([], first), 1);
  assert.match(first.stderr.value, /offline/);
  assert.ok(existsSync(appPluginDir(home, name)));
  writeManifest(repoDir, "developer", [original]);

  const retry = grokBuildRuntime(repoDir, home);
  assert.equal(main([], retry), 0);
  assert.match(harnessCalls(retry, "git").join(" "), /fixture\/old/);

  const later = grokBuildRuntime(repoDir, home);
  later.installedCommands.add("agy");
  later.agyPlugins = [name];
  assert.equal(main([], later), 0);
  assert.deepEqual(harnessCalls(later, "git"), []);
  assert.ok(harnessCalls(later, "agy").includes("plugin install https://github.com/fixture/old"));

  const steady = grokBuildRuntime(repoDir, home);
  steady.installedCommands.add("agy");
  steady.agyPlugins = [name];
  assert.equal(main([], steady), 0);
  assert.deepEqual(harnessCalls(steady, "agy"), ["plugin list --json"]);
});

test("rejects two sources competing for one name-only installation before writes", () => {
  const { repoDir, home } = createFixture();
  writeManifest(
    repoDir,
    "developer",
    ["one", "two"].map((marketplaceId) => ({
      marketplace: `fixture/${marketplaceId}`,
      name: "shared-plugin",
      harnesses: ["grok-build"],
    })),
  );
  const runtime = grokBuildRuntime(repoDir, home);
  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /shared-plugin.*grok-build/);
  assert.deepEqual(harnessCalls(runtime, "git"), []);
  assert.ok(!existsSync(pluginLockPath(home)));
});

test("recovers either side of an interrupted Grok Build replacement before a normal sync", () => {
  for (const published of [false, true]) {
    const { repoDir, home } = createFixture();
    const name = "shared-plugin";
    const backup = join(home, ".cursor/plugins/.dotfiles-previous", name);
    const target = appPluginDir(home, name);
    mkdirSync(backup, { recursive: true });
    writeFileSync(join(backup, "version"), "old");

    if (published) {
      mkdirSync(target, { recursive: true });
      writeFileSync(join(target, "version"), "new");
    }

    assert.equal(main([], grokBuildRuntime(repoDir, home)), 0);
    assert.equal(readFileSync(join(target, "version"), "utf8"), published ? "new" : "old");
    assert.ok(!existsSync(backup));
  }
});

test("installs Grok Build plugins into the app without calling the CLI", () => {
  const { repoDir, home } = createFixture();
  const runtime = grokBuildRuntime(repoDir, home);

  assert.equal(main([], runtime), 0);
  assert.deepEqual(harnessCalls(runtime, "grok"), []);

  for (const name of ["shared-plugin", "second-plugin"]) {
    const dir = appPluginDir(home, name);
    assert.deepEqual(JSON.parse(readFileSync(join(dir, ".cursor-plugin", "plugin.json"), "utf8")), {
      name,
    });
    assert.ok(existsSync(join(dir, "skills", "probe", "SKILL.md")));
    assert.equal(existsSync(join(dir, ".git")), false);
  }

  assert.deepEqual(readdirSync(join(home, ".cursor", "plugins")), ["local"]);
  const lock = Schema.decodeSync(LockedPlugins)(readFileSync(pluginLockPath(home), "utf8"));
  assert.ok(lock.plugins.every((plugin) => plugin.harnesses.includes("grok-build")));
});

test("refreshes installed Grok Build plugins only on --update", () => {
  const { repoDir, home } = createFixture();
  assert.equal(main([], grokBuildRuntime(repoDir, home)), 0);
  const stale = join(appPluginDir(home, "shared-plugin"), "stale.md");
  writeFileSync(stale, "stale");

  const steady = grokBuildRuntime(repoDir, home);
  assert.equal(main([], steady), 0);
  assert.deepEqual(harnessCalls(steady, "git"), []);
  assert.ok(existsSync(stale));

  const updated = grokBuildRuntime(repoDir, home);
  assert.equal(main(["--update"], updated), 0);
  assert.equal(existsSync(stale), false);
});

test("removes a dropped Grok Build plugin from the app", () => {
  const { repoDir, home } = createFixture();
  const retired = { marketplace: "fixture/retired-market", name: "retired-plugin" };
  const harnesses = PLUGIN_HARNESSES.filter((harness) => harness !== "antigravity");
  writePluginLock(home, [
    ...fixtureSharedPlugins.map((plugin) => ({ ...plugin, harnesses })),
    { ...retired, harnesses },
  ]);
  mkdirSync(appPluginDir(home, "retired-plugin"), { recursive: true });

  const runtime = grokBuildRuntime(repoDir, home);
  assert.equal(main([], runtime), 0);
  assert.deepEqual(harnessCalls(runtime, "grok"), []);
  assert.equal(existsSync(appPluginDir(home, "retired-plugin")), false);
  const lock = Schema.decodeSync(LockedPlugins)(readFileSync(pluginLockPath(home), "utf8"));
  assert.deepEqual(
    lock.plugins.map((plugin) => plugin.name),
    ["shared-plugin", "second-plugin"],
  );
});

test("leaves a Grok Build plugin installed from an app marketplace to the app", () => {
  const { repoDir, home } = createFixture();
  const cached = join(home, ".cursor", "plugins", "cache", "shared-market", "shared-plugin", "abc");
  mkdirSync(cached, { recursive: true });
  writeFileSync(join(cached, ".cache-complete"), "");
  mkdirSync(appPluginDir(home, "shared-plugin"), { recursive: true });

  const runtime = grokBuildRuntime(repoDir, home);
  assert.equal(main(["--update"], runtime), 0);
  assert.equal(existsSync(appPluginDir(home, "shared-plugin")), false);
  assert.ok(existsSync(join(appPluginDir(home, "second-plugin"), ".cursor-plugin", "plugin.json")));
  assert.match(runtime.stdout.value, /remove shared-plugin, installed from a marketplace/);
});

test("installs only Antigravity-selected plugins into agy and skips sources it cannot install", () => {
  const { repoDir, home } = createFixture();
  const local = join(home, "local-market");
  mkdirSync(local);
  writeManifest(repoDir, "developer", [
    { marketplace: "fixture/shared-market", name: "shared-plugin" },
    { marketplace: "fixture/claude-market", name: "claude-plugin", harnesses: ["claude"] },
    {
      marketplace: local,
      marketplaceId: "local",
      name: "local-plugin",
      harnesses: ["antigravity"],
    },
    {
      marketplace: "ssh://git@git.example.test/private/market.git",
      marketplaceId: "private",
      name: "private-plugin",
      harnesses: ["claude", "antigravity"],
    },
  ]);

  const runtime = new FixtureRuntime(repoDir, home);
  runtime.installedCommands.add("agy");
  assert.equal(main([], runtime), 0, runtime.stderr.value);
  assert.deepEqual(harnessCalls(runtime, "agy"), [
    "plugin list --json",
    "plugin install https://github.com/fixture/shared-market",
    `plugin install ${local}`,
  ]);
  assert.match(
    runtime.stdout.value,
    /Skipping Antigravity plugin private-plugin@private: agy installs only GitHub or local directory sources/,
  );
});

test("removes a dropped Antigravity plugin with agy", () => {
  const { repoDir, home } = createFixture();
  const retired = { marketplace: "fixture/retired-market", name: "retired-plugin" };
  const harnesses = ["claude", "antigravity"];
  writePluginLock(home, [
    ...fixtureSharedPlugins.map((plugin) => ({ ...plugin, harnesses })),
    { ...retired, harnesses },
  ]);

  const runtime = new FixtureRuntime(repoDir, home);
  runtime.installedCommands.add("agy");
  runtime.agyPlugins = ["shared-plugin", "second-plugin"];
  assert.equal(main([], runtime), 0);
  assert.deepEqual(harnessCalls(runtime, "agy"), [
    "plugin list --json",
    "plugin uninstall retired-plugin",
  ]);
  const lock = Schema.decodeSync(LockedPlugins)(readFileSync(pluginLockPath(home), "utf8"));
  assert.deepEqual(
    lock.plugins.map((plugin) => plugin.name),
    ["shared-plugin", "second-plugin"],
  );
});

test("builds Codex rules only from plugins selected for Codex", () => {
  const { repoDir, home } = createFixture();
  writeManifest(repoDir, "developer", [
    { marketplace: "fixture/shared-market", name: "shared-plugin", harnesses: ["codex"] },
    { marketplace: "fixture/shared-market", name: "second-plugin", harnesses: ["claude"] },
  ]);

  for (const name of ["shared-plugin", "second-plugin"]) {
    const rules = join(home, ".codex/plugins/cache/shared-market", name, "1.0.0/rules");
    mkdirSync(rules, { recursive: true });
    writeFileSync(join(rules, "rule.md"), `## ${name}\n`);
  }

  const runtime = new FixtureRuntime(repoDir, home);
  runtime.codexPlugins = ["shared-plugin", "second-plugin"];
  assert.equal(main([], runtime), 0, runtime.stderr.value);
  assert.equal(readFileSync(join(home, ".codex/AGENTS.md"), "utf8"), "## shared-plugin\n");
});

test("keeps existing Codex rules when a later marketplace cannot be listed", () => {
  const { repoDir, home } = createFixture();
  writeManifest(repoDir, "developer", [
    { marketplace: "fixture/shared-market", name: "shared-plugin", harnesses: ["codex"] },
    { marketplace: "fixture/other-market", name: "other-plugin", harnesses: ["codex"] },
  ]);
  const target = join(home, ".codex/AGENTS.md");
  mkdirSync(join(home, ".codex"), { recursive: true });
  writeFileSync(target, "existing rules\n");

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([
      [
        "codex plugin list --marketplace other-market --json",
        { stdout: "", stderr: "unavailable" },
      ],
    ]),
  });

  runtime.codexPlugins = ["shared-plugin"];

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /other-market --json.*unavailable/s);
  assert.equal(readFileSync(target, "utf8"), "existing rules\n");
});
