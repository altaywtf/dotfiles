import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { Schema } from "effect";
import { afterEach, test } from "vite-plus/test";

import { readProfileModel } from "../profiles/model.ts";
import { writeLayer } from "./layer-fixture.ts";
import { main } from "./mcps.ts";
import { HARNESSES } from "./harness.ts";
import type { Runtime } from "./runtime.ts";

const repoRoot = resolve(import.meta.dirname, "..");
const profileModel = readProfileModel(join(repoRoot, "profiles/profiles.json"));

type CommandCall = {
  command: string;
  args: ReadonlyArray<string>;
};

type FixtureFailure = {
  stderr: string;
  stdout: string;
};

type FixtureResult = {
  status: number;
  stdout: string;
  stderr: string;
};

type FixtureOptions = {
  failures?: ReadonlyMap<string, FixtureFailure>;
  outputs?: ReadonlyMap<string, string>;
  sequences?: ReadonlyMap<string, Array<FixtureResult>>;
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
  readonly failures: ReadonlyMap<string, FixtureFailure>;
  readonly outputs: ReadonlyMap<string, string>;
  readonly sequences: Map<string, Array<FixtureResult>>;
  readonly profile: string;
  readonly repoDir: string;

  constructor(repoDir: string, home: string, options: FixtureOptions = {}) {
    this.repoDir = repoDir;
    this.failures = options.failures ?? new Map();
    this.outputs = options.outputs ?? new Map();
    this.sequences = new Map(options.sequences ?? []);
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

    const key = `${command} ${args.join(" ")}`;
    const next = this.sequences.get(key)?.shift();

    if (next !== undefined) {
      return next;
    }

    const diagnostic = this.failures.get(key);

    if (diagnostic !== undefined) {
      return { status: 1, stdout: diagnostic.stdout, stderr: diagnostic.stderr };
    }

    return { status: 0, stdout: this.outputs.get(key) ?? "", stderr: "" };
  }
}

const temporaryDirectories: Array<string> = [];

const fixtureSharedMcps = [{ name: "shared-mcp", url: "https://mcp.fixture.test/mcp" }];

const fixturePersonalMcps = [
  { name: "personal-mcp", url: "https://personal.fixture.test/mcp", harnesses: ["claude"] },
];

afterEach(() => {
  for (const path of temporaryDirectories.splice(0)) {
    rmSync(path, { force: true, recursive: true });
  }
});

const LockedMcps = Schema.fromJsonString(
  Schema.Struct({
    mcps: Schema.Array(
      Schema.Struct({ name: Schema.String, harnesses: Schema.Array(Schema.String) }),
    ),
  }),
);

type Fixture = { repoDir: string; home: string };

function createFixture(): Fixture {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-agents-mcps-"));
  temporaryDirectories.push(root);
  const repoDir = join(root, "repo");
  const home = join(root, "home");

  mkdirSync(join(repoDir, "agents"), { recursive: true });
  mkdirSync(join(repoDir, "profiles"), { recursive: true });
  mkdirSync(home, { recursive: true });
  mkdirSync(join(home, ".local/state/dotfiles/agents"), { recursive: true });
  writeFileSync(
    join(repoDir, "profiles", "profiles.json"),
    readFileSync(join(repoRoot, "profiles", "profiles.json")),
  );
  writeManifest(repoDir, "base", fixtureSharedMcps);
  writeManifest(repoDir, "personal", fixturePersonalMcps);

  return { repoDir, home };
}

function writeManifest(repoDir: string, layer: string, mcps: Schema.Json): void {
  writeLayer(repoDir, layer, { mcps });
}

function harnessCalls(runtime: FixtureRuntime, binary: string): Array<string> {
  return runtime.calls.filter((call) => call.command === binary).map((call) => call.args.join(" "));
}

function mcpLockPath(home: string): string {
  return join(home, ".local/state/dotfiles/agents", "mcps.lock.json");
}

function writeMcpLock(home: string, mcps: Schema.Json): void {
  mkdirSync(dirname(mcpLockPath(home)), { recursive: true });
  writeFileSync(mcpLockPath(home), JSON.stringify({ version: 1, mcps }, null, 2));
}

test("adds each mcp its harness config does not know", () => {
  const { repoDir, home } = createFixture();

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([["claude mcp get shared-mcp", { stdout: "", stderr: "not found" }]]),
  });

  assert.equal(main([], runtime), 0);
  assert.deepEqual(harnessCalls(runtime, "claude"), [
    "mcp get shared-mcp",
    "mcp add -t http -s user shared-mcp https://mcp.fixture.test/mcp",
  ]);
  assert.deepEqual(harnessCalls(runtime, "codex"), [
    "mcp get shared-mcp",
    "mcp add shared-mcp --url https://mcp.fixture.test/mcp",
  ]);
  assert.match(runtime.stdout.value, /MCP layers: base, workstation/);
  assert.match(runtime.stdout.value, /Done\./);
});

test.each([
  ["claude", "shared-mcp:\n  Type: http\n  URL: https://mcp.fixture.test/mcp\n", "Claude Code"],
  ["codex", "shared-mcp\n  url: https://mcp.fixture.test/mcp\n", "Codex"],
])("skips a %s mcp whose URL already matches", (binary, configured, label) => {
  const { repoDir, home } = createFixture();

  const runtime = new FixtureRuntime(repoDir, home, {
    outputs: new Map([[`${binary} mcp get shared-mcp`, configured]]),
  });

  assert.equal(main([], runtime), 0);
  assert.deepEqual(harnessCalls(runtime, binary), ["mcp get shared-mcp"]);
  assert.match(runtime.stdout.value, new RegExp(`${label}: shared-mcp is already configured`));
});

test("replaces a Claude mcp whose URL changed", () => {
  const { repoDir, home } = createFixture();

  const runtime = new FixtureRuntime(repoDir, home, {
    outputs: new Map([
      [
        "claude mcp get shared-mcp",
        "shared-mcp:\n  Type: http\n  URL: https://old.fixture.test/mcp\n",
      ],
    ]),
  });

  assert.equal(main([], runtime), 0);
  assert.deepEqual(harnessCalls(runtime, "claude"), [
    "mcp get shared-mcp",
    "mcp remove -s user shared-mcp",
    "mcp add -t http -s user shared-mcp https://mcp.fixture.test/mcp",
  ]);
});

function writeHelperMcp(repoDir: string): void {
  writeManifest(repoDir, "base", [
    {
      name: "auth-mcp",
      url: "https://auth.fixture.test/mcp",
      harnesses: ["claude"],
      headersHelper: "~/bin/auth-headers",
    },
  ]);
}

function writeClaudeConfig(home: string, headersHelper?: string): void {
  const entry = {
    type: "http",
    url: "https://auth.fixture.test/mcp",
    headersHelper: headersHelper || undefined,
  };

  writeFileSync(join(home, ".claude.json"), JSON.stringify({ mcpServers: { "auth-mcp": entry } }));
}

const configuredAuthMcp = new Map([
  ["claude mcp get auth-mcp", "auth-mcp:\n  Type: http\n  URL: https://auth.fixture.test/mcp\n"],
]);

test("adds a Claude mcp with its expanded headers helper", () => {
  const { repoDir, home } = createFixture();
  writeHelperMcp(repoDir);

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([["claude mcp get auth-mcp", { stdout: "", stderr: "not found" }]]),
  });

  assert.equal(main([], runtime), 0);

  const config = JSON.stringify({
    type: "http",
    url: "https://auth.fixture.test/mcp",
    headersHelper: join(home, "bin/auth-headers"),
  });

  assert.deepEqual(harnessCalls(runtime, "claude"), [
    "mcp get auth-mcp",
    `mcp add-json -s user auth-mcp ${config}`,
  ]);
  assert.deepEqual(harnessCalls(runtime, "codex"), []);
});

test("keeps a Claude mcp whose headers helper already matches", () => {
  const { repoDir, home } = createFixture();
  writeHelperMcp(repoDir);
  writeClaudeConfig(home, join(home, "bin/auth-headers"));
  const runtime = new FixtureRuntime(repoDir, home, { outputs: configuredAuthMcp });

  assert.equal(main([], runtime), 0);
  assert.deepEqual(harnessCalls(runtime, "claude"), ["mcp get auth-mcp"]);
});

test("re-adds a Claude mcp whose config lacks its headers helper", () => {
  const { repoDir, home } = createFixture();
  writeHelperMcp(repoDir);
  writeClaudeConfig(home);
  const runtime = new FixtureRuntime(repoDir, home, { outputs: configuredAuthMcp });

  assert.equal(main([], runtime), 0);
  assert.deepEqual(harnessCalls(runtime, "claude").slice(0, 2), [
    "mcp get auth-mcp",
    "mcp remove -s user auth-mcp",
  ]);
  assert.match(harnessCalls(runtime, "claude")[2] ?? "", /^mcp add-json -s user auth-mcp /);
});

const oauthMcp = {
  name: "oauth-mcp",
  url: "https://oauth.fixture.test/mcp",
  oauth: { clientId: "client-1", callbackPort: 8080 },
};

const configuredOAuthMcp = new Map([
  ["claude mcp get oauth-mcp", "oauth-mcp:\n  Type: http\n  URL: https://oauth.fixture.test/mcp\n"],
  ["codex mcp get oauth-mcp", "oauth-mcp\n  url: https://oauth.fixture.test/mcp\n"],
]);

function writeSavedOAuth(home: string, clientId: string, port: number): void {
  writeFileSync(
    join(home, ".claude.json"),
    JSON.stringify({
      mcpServers: {
        "oauth-mcp": { type: "http", url: oauthMcp.url, oauth: { clientId, callbackPort: port } },
      },
    }),
  );
  mkdirSync(join(home, ".codex"), { recursive: true });
  writeFileSync(
    join(home, ".codex", "config.toml"),
    [
      "[mcp_servers.oauth-mcp]",
      `url = "${oauthMcp.url}"`,
      "",
      "[mcp_servers.oauth-mcp.oauth]",
      `client_id = "${clientId}"`,
      `callback_url = "http://localhost:${port}/callback/abc"`,
      "",
    ].join("\n"),
  );
}

const claudeOAuthAdd = `mcp add-json -s user oauth-mcp ${JSON.stringify({
  type: "http",
  url: oauthMcp.url,
  oauth: oauthMcp.oauth,
})}`;

const codexOAuthAdd =
  'mcp add -c mcp_oauth_callback_url="http://localhost:8080/callback" oauth-mcp --url https://oauth.fixture.test/mcp --oauth-client-id client-1';

test("adds an OAuth mcp with its pre-registered client on both harnesses", () => {
  const { repoDir, home } = createFixture();
  writeManifest(repoDir, "base", [oauthMcp]);

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([
      ["claude mcp get oauth-mcp", { stdout: "", stderr: "not found" }],
      ["codex mcp get oauth-mcp", { stdout: "", stderr: "not found" }],
    ]),
  });

  assert.equal(main([], runtime), 0);
  assert.deepEqual(harnessCalls(runtime, "claude"), ["mcp get oauth-mcp", claudeOAuthAdd]);
  assert.deepEqual(harnessCalls(runtime, "codex"), ["mcp get oauth-mcp", codexOAuthAdd]);
});

test("keeps an OAuth mcp whose saved client matches", () => {
  const { repoDir, home } = createFixture();
  writeManifest(repoDir, "base", [oauthMcp]);
  writeSavedOAuth(home, "client-1", 8080);
  const runtime = new FixtureRuntime(repoDir, home, { outputs: configuredOAuthMcp });

  assert.equal(main([], runtime), 0);
  assert.deepEqual(harnessCalls(runtime, "claude"), ["mcp get oauth-mcp"]);
  assert.deepEqual(harnessCalls(runtime, "codex"), ["mcp get oauth-mcp"]);
});

test.each([
  ["client ID", "client-0", 8080],
  ["callback port", "client-1", 9090],
])("re-adds an OAuth mcp whose saved %s drifted", (_case, clientId, port) => {
  const { repoDir, home } = createFixture();
  writeManifest(repoDir, "base", [oauthMcp]);
  writeSavedOAuth(home, clientId, port);
  const runtime = new FixtureRuntime(repoDir, home, { outputs: configuredOAuthMcp });

  assert.equal(main([], runtime), 0);
  assert.deepEqual(harnessCalls(runtime, "claude"), [
    "mcp get oauth-mcp",
    "mcp remove -s user oauth-mcp",
    claudeOAuthAdd,
  ]);
  assert.deepEqual(harnessCalls(runtime, "codex"), ["mcp get oauth-mcp", codexOAuthAdd]);
});

test("downgrades a Codex add whose config landed before its login step failed", () => {
  const { repoDir, home } = createFixture();

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([
      [
        "codex mcp add shared-mcp --url https://mcp.fixture.test/mcp",
        { stdout: "", stderr: "Error: timed out waiting for OAuth callback" },
      ],
    ]),
    sequences: new Map([
      [
        "codex mcp get shared-mcp",
        [
          { status: 1, stdout: "", stderr: "not found" },
          { status: 0, stdout: "shared-mcp\n  url: https://mcp.fixture.test/mcp\n", stderr: "" },
        ],
      ],
    ]),
  });

  assert.equal(main([], runtime), 0);
  assert.match(
    runtime.stdout.value,
    /Codex: shared-mcp is configured, but its login did not finish; run 'codex mcp login shared-mcp'/,
  );
});

test("narrows an MCP to its selected harnesses", () => {
  const { repoDir, home } = createFixture();

  const runtime = new FixtureRuntime(repoDir, home, {
    profile: "workstation personal",
    failures: new Map([
      ["claude mcp get shared-mcp", { stdout: "", stderr: "not found" }],
      ["claude mcp get personal-mcp", { stdout: "", stderr: "not found" }],
    ]),
  });

  assert.equal(main(["--profile", "workstation personal"], runtime), 0);
  assert.ok(
    harnessCalls(runtime, "claude").includes(
      "mcp add -t http -s user personal-mcp https://personal.fixture.test/mcp",
    ),
  );
  assert.equal(
    harnessCalls(runtime, "codex").some((call) => call.includes("personal-mcp")),
    false,
  );
});

test("reports every failing command with a redacted diagnostic", () => {
  const { repoDir, home } = createFixture();

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([
      [
        "codex mcp add shared-mcp --url https://mcp.fixture.test/mcp",
        { stdout: "", stderr: "connection refused\ntoken=stderr-secret" },
      ],
    ]),
  });

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /MCP sync failed for 1 command:/);
  assert.match(
    runtime.stderr.value,
    /Codex: mcp add shared-mcp --url https:\/\/mcp\.fixture\.test\/mcp \(exit 1\)/,
  );
  assert.match(runtime.stderr.value, /token=\[REDACTED\]/);
  assert.doesNotMatch(runtime.stderr.value, /stderr-secret/);
  assert.doesNotMatch(runtime.stdout.value, /Done\./);
});

test("refuses an unknown profile before touching a harness", () => {
  const { repoDir, home } = createFixture();
  const runtime = new FixtureRuntime(repoDir, home, { profile: "unsupported" });

  assert.equal(main([], runtime), 3);
  assert.match(runtime.stderr.value, /MCP sync failed: Profile resolution failed/);
  assert.equal(runtime.calls.length, 1);
});

test("rejects unknown arguments and prints help without applying", () => {
  const { repoDir, home } = createFixture();
  const rejected = new FixtureRuntime(repoDir, home);
  assert.equal(main(["--update"], rejected), 2);
  assert.match(rejected.stderr.value, /Unknown argument: --update/);
  assert.equal(rejected.calls.length, 0);

  const helped = new FixtureRuntime(repoDir, home);
  assert.equal(main(["--help"], helped), 0);
  assert.match(helped.stdout.value, /Usage: \.\/agents\/mcps\.ts \[--profile PROFILE\]/);
  assert.equal(helped.calls.length, 0);
});

test("initializes a missing ownership lock without removing unowned MCPs", () => {
  const { repoDir, home } = createFixture();

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([["claude mcp get shared-mcp", { stdout: "", stderr: "not found" }]]),
  });

  assert.equal(main([], runtime), 0);
  assert.equal(
    harnessCalls(runtime, "claude").some((call) => call.includes("remove")),
    false,
  );
  assert.deepEqual(JSON.parse(readFileSync(mcpLockPath(home), "utf8")), {
    version: 1,
    mcps: [{ name: "shared-mcp", harnesses: [...HARNESSES] }],
  });
  assert.match(
    runtime.stdout.value,
    /Initializing managed MCP lock without removing existing MCPs/,
  );
});

test("prunes dropped mcps on present harnesses and defers absent ones until their CLI returns", () => {
  const { repoDir, home } = createFixture();
  writeManifest(repoDir, "base", [
    ...fixtureSharedMcps,
    { name: "second-mcp", url: "https://second.fixture.test/mcp" },
  ]);
  writeMcpLock(home, [
    { name: "shared-mcp", harnesses: [...HARNESSES] },
    { name: "retired-mcp", harnesses: [...HARNESSES] },
  ]);

  const removals = (runtime: FixtureRuntime, binary: string) =>
    harnessCalls(runtime, binary).filter((call) => call.startsWith("mcp remove "));

  const lockedHarnesses = () =>
    Object.fromEntries(
      Schema.decodeSync(LockedMcps)(readFileSync(mcpLockPath(home), "utf8")).mcps.map((mcp) => [
        mcp.name,
        [...mcp.harnesses].sort(),
      ]),
    );

  const outputs = new Map(
    [
      ["shared-mcp", "https://mcp.fixture.test/mcp"],
      ["second-mcp", "https://second.fixture.test/mcp"],
    ].map(([name, url]) => [`claude mcp get ${name}`, `${name}:\n  Type: http\n  URL: ${url}\n`]),
  );

  const withoutCodex = new FixtureRuntime(repoDir, home, { outputs });
  withoutCodex.installedCommands.delete("codex");
  assert.equal(main([], withoutCodex), 0);
  assert.deepEqual(removals(withoutCodex, "claude"), ["mcp remove -s user retired-mcp"]);
  assert.deepEqual(harnessCalls(withoutCodex, "codex"), []);
  assert.match(withoutCodex.stdout.value, /Skipping Codex MCPs: 'codex' is not installed/);
  assert.match(withoutCodex.stdout.value, /Skipping Codex MCP removal: 'codex' is not installed/);
  assert.deepEqual(lockedHarnesses(), {
    "shared-mcp": ["claude", "codex"],
    "second-mcp": ["claude"],
    "retired-mcp": ["codex"],
  });

  const withCodex = new FixtureRuntime(repoDir, home, { outputs });
  assert.equal(main([], withCodex), 0);
  assert.deepEqual(removals(withCodex, "claude"), []);
  assert.deepEqual(removals(withCodex, "codex"), ["mcp remove retired-mcp"]);
  assert.deepEqual(lockedHarnesses(), {
    "shared-mcp": ["claude", "codex"],
    "second-mcp": ["claude", "codex"],
  });
});

test("recover an added MCP after a later add fails and selection changes", () => {
  const { repoDir, home } = createFixture();

  const first = new FixtureRuntime(repoDir, home, {
    failures: new Map([
      ["claude mcp get shared-mcp", { stdout: "", stderr: 'No MCP server named "shared-mcp".' }],
      [
        "codex mcp add shared-mcp --url https://mcp.fixture.test/mcp",
        { stdout: "", stderr: "failed" },
      ],
    ]),
  });

  assert.equal(main([], first), 1);
  writeManifest(repoDir, "base", []);
  const retry = new FixtureRuntime(repoDir, home);
  assert.equal(main([], retry), 0, retry.stderr.value);
  assert.deepEqual(harnessCalls(retry, "claude"), ["mcp remove -s user shared-mcp"]);
  assert.deepEqual(harnessCalls(retry, "codex"), []);
});

test("does not prune or advance ownership when an add fails", () => {
  const { repoDir, home } = createFixture();

  const previous = {
    version: 1,
    mcps: [
      { name: "shared-mcp", harnesses: [...HARNESSES] },
      { name: "retired-mcp", harnesses: ["claude"] },
    ],
  };

  writeMcpLock(home, previous.mcps);

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([
      [
        "codex mcp add shared-mcp --url https://mcp.fixture.test/mcp",
        { stdout: "", stderr: "add failed" },
      ],
    ]),
  });

  assert.equal(main([], runtime), 1);
  assert.equal(
    harnessCalls(runtime, "claude").some((call) => call.includes("retired-mcp")),
    false,
  );
  assert.deepEqual(JSON.parse(readFileSync(mcpLockPath(home), "utf8")), previous);
});

test("does not advance ownership when a managed removal fails", () => {
  const { repoDir, home } = createFixture();

  const previous = {
    version: 1,
    mcps: [
      { name: "shared-mcp", harnesses: [...HARNESSES] },
      { name: "retired-mcp", harnesses: ["claude"] },
    ],
  };

  writeMcpLock(home, previous.mcps);

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([
      ["claude mcp remove -s user retired-mcp", { stdout: "", stderr: "remove failed" }],
    ]),
  });

  assert.equal(main([], runtime), 1);
  assert.ok(harnessCalls(runtime, "claude").includes("mcp remove -s user retired-mcp"));
  assert.deepEqual(JSON.parse(readFileSync(mcpLockPath(home), "utf8")), previous);
  assert.match(runtime.stderr.value, /MCP sync failed for 1 command:/);
});

test.each([
  [
    "no explicit harness membership",
    { name: "shared-mcp" },
    /harnesses must be an explicit unique non-empty subset/,
  ],
  ["an unsafe name", { name: "../escape", harnesses: ["claude"] }, /must have a safe name/],
])("rejects an ownership lock entry with %s before changing mcps", (_case, entry, message) => {
  const { repoDir, home } = createFixture();
  writeMcpLock(home, [entry]);
  const runtime = new FixtureRuntime(repoDir, home);

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /Invalid managed MCP lock/);
  assert.match(runtime.stderr.value, message);
  assert.equal(runtime.calls.length, 1);
});

test("the executable TypeScript entrypoint runs the CLI", () => {
  const scriptPath = join(import.meta.dirname, "mcps.ts");
  const result = spawnSync(scriptPath, ["unexpected"], { encoding: "utf8" });

  assert.equal(result.status, 2);
  assert.match(result.stderr, /Usage: \.\/agents\/mcps\.ts \[--profile PROFILE\]/);
  assert.match(result.stderr, /Unknown argument: unexpected/);
});

test("another checkout without the overlay keeps overlay-owned mcps", () => {
  const { repoDir, home } = createFixture();
  writeFileSync(
    join(repoDir, "agents", "local.json"),
    JSON.stringify({ mcps: [{ name: "machine-mcp", url: "https://machine.fixture.test/mcp" }] }),
    { mode: 0o600 },
  );
  assert.equal(main([], new FixtureRuntime(repoDir, home)), 0);

  writeFileSync(join(repoDir, "agents/local.json"), '{"skills":[]}');
  const omitted = new FixtureRuntime(repoDir, home);
  assert.equal(main([], omitted), 0);
  assert.ok(!harnessCalls(omitted, "claude").includes("mcp remove -s user machine-mcp"));

  const other = new FixtureRuntime(createFixture().repoDir, home);
  assert.equal(main([], other), 0);
  assert.equal(
    harnessCalls(other, "claude").some((call) => call.includes("remove -s user machine-mcp")),
    false,
  );
  assert.ok(
    Schema.decodeSync(LockedMcps)(readFileSync(mcpLockPath(home), "utf8")).mcps.some(
      (mcp) => mcp.name === "machine-mcp",
    ),
  );
});

test("a checkout selecting another checkout's overlay mcp keeps both harness sets", () => {
  const { repoDir, home } = createFixture();
  writeFileSync(
    join(repoDir, "agents", "local.json"),
    JSON.stringify({
      mcps: [
        { name: "machine-mcp", url: "https://machine.fixture.test/mcp", harnesses: ["claude"] },
      ],
    }),
    { mode: 0o600 },
  );
  assert.equal(main([], new FixtureRuntime(repoDir, home)), 0);

  const other = createFixture().repoDir;
  writeFileSync(
    join(other, "agents", "local.json"),
    JSON.stringify({
      mcps: [
        { name: "machine-mcp", url: "https://machine.fixture.test/mcp", harnesses: ["codex"] },
      ],
    }),
    { mode: 0o600 },
  );
  const runtime = new FixtureRuntime(other, home);
  assert.equal(main([], runtime), 0);
  assert.equal(harnessCalls(runtime, "claude").includes("mcp remove -s user machine-mcp"), false);

  const locked = Schema.decodeSync(LockedMcps)(readFileSync(mcpLockPath(home), "utf8")).mcps.find(
    (mcp) => mcp.name === "machine-mcp",
  );

  assert.deepEqual(locked?.harnesses, ["claude", "codex"]);
});

test("personal profiles own Paper on all installed harnesses and remove it on profile change", () => {
  const { repoDir, home } = createFixture();

  function sync(profile: string) {
    const runtime = new FixtureRuntime(repoDir, home, {
      profile,
      failures: new Map([["claude mcp get paper", { stdout: "", stderr: "not found" }]]),
    });

    runtime.installedCommands.add("agy");
    assert.equal(main([], runtime), 0, runtime.stderr.value);

    return runtime.calls
      .filter((call) => call.args.includes("paper"))
      .map((call) => [call.command, ...call.args].join(" "));
  }

  const bin = join(home, ".paper/bin/paper");

  writeMcpLock(home, [{ name: "paper", harnesses: ["opencode"] }]);
  assert.deepEqual(sync("workstation"), []);
  assert.deepEqual(
    sync("workstation personal").filter((call) => call.includes(" add ")),
    [
      `claude mcp add -s user paper -- ${bin} mcp`,
      `codex mcp add paper -- ${bin} mcp`,
      `agy mcp add paper ${bin} mcp`,
    ],
  );
  assert.ok(sync("devbox personal").some((call) => call.includes("claude mcp add")));
  assert.deepEqual(sync("devbox"), [
    "claude mcp remove -s user paper",
    "codex mcp remove paper",
    "agy mcp remove paper",
  ]);
});
