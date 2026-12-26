import assert from "node:assert/strict";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { Schema } from "effect";
import { test } from "vite-plus/test";

import { writeLayer } from "./layer-fixture.ts";
import { HARNESSES } from "./harness.ts";
import { agentDirectories, FixtureRuntime } from "./runtime-fixture.ts";
import { main } from "./sync.ts";

const fixtureSharedMcps = [{ name: "shared-mcp", url: "https://mcp.fixture.test/mcp" }];
const claudeAdd = "mcp add -t http -s user shared-mcp https://mcp.fixture.test/mcp";
const codexAdd = "mcp add shared-mcp --url https://mcp.fixture.test/mcp";
const removeRetired = "claude mcp remove -s user retired-mcp";

function mcpRuntime(repoDir: string, home: string) {
  const runtime = new FixtureRuntime(repoDir, home);
  runtime.fail("claude mcp get shared-mcp", "not found");
  runtime.allow(`claude ${claudeAdd}`, "codex mcp get shared-mcp", `codex ${codexAdd}`);

  return runtime;
}

const LockedMcps = Schema.fromJsonString(
  Schema.Struct({
    mcps: Schema.Array(
      Schema.Struct({ name: Schema.String, harnesses: Schema.Array(Schema.String) }),
    ),
  }),
);

function createFixture(mcps?: Schema.Json) {
  const { repoDir, home } = agentDirectories();
  writeLayer(repoDir, "base", { mcps: mcps ?? fixtureSharedMcps });
  writeLayer(repoDir, "personal", {
    mcps: [
      { name: "personal-mcp", url: "https://personal.fixture.test/mcp", harnesses: ["claude"] },
    ],
  });

  const runtime =
    mcps === undefined ? mcpRuntime(repoDir, home) : new FixtureRuntime(repoDir, home);

  return { repoDir, home, runtime };
}

function mcpLockPath(home: string): string {
  return join(home, ".local/state/dotfiles/agents", "mcps.lock.json");
}

function writeMcpLock(home: string, mcps: Schema.Json): void {
  writeFileSync(mcpLockPath(home), JSON.stringify({ version: 1, mcps }, null, 2));
}

test("adds missing MCPs and initializes ownership without removals", () => {
  const { home, runtime } = createFixture();

  assert.equal(main([], runtime), 0);
  assert.deepEqual(runtime.argsFor("claude"), ["mcp get shared-mcp", claudeAdd]);
  assert.deepEqual(runtime.argsFor("codex"), ["mcp get shared-mcp", codexAdd]);
  assert.deepEqual(JSON.parse(readFileSync(mcpLockPath(home), "utf8")), {
    version: 1,
    mcps: [{ name: "shared-mcp", harnesses: ["claude", "codex"] }],
  });
  assert.match(
    runtime.stdout.value,
    /Initializing managed MCP lock without removing existing MCPs/,
  );
  assert.match(runtime.stdout.value, /MCP layers: base, workstation/);
  assert.match(runtime.stdout.value, /Done\./);
});

test.each([
  ["claude", "shared-mcp:\n  Type: http\n  URL: https://mcp.fixture.test/mcp\n", "Claude Code"],
  ["codex", "shared-mcp\n  url: https://mcp.fixture.test/mcp\n", "Codex"],
])("skips a %s mcp whose URL already matches", (binary, configured, label) => {
  const { runtime } = createFixture();
  runtime.replies.set(`${binary} mcp get shared-mcp`, { stdout: configured });

  assert.equal(main([], runtime), 0);
  assert.deepEqual(runtime.argsFor(binary), ["mcp get shared-mcp"]);
  assert.match(runtime.stdout.value, new RegExp(`${label}: shared-mcp is already configured`));
});

test("replaces a Claude mcp whose URL changed", () => {
  const { runtime } = createFixture();
  runtime.allow("claude mcp remove -s user shared-mcp");
  runtime.replies.set("claude mcp get shared-mcp", {
    stdout: "shared-mcp:\n  Type: http\n  URL: https://old.fixture.test/mcp\n",
  });

  assert.equal(main([], runtime), 0);
  assert.deepEqual(runtime.argsFor("claude"), [
    "mcp get shared-mcp",
    "mcp remove -s user shared-mcp",
    claudeAdd,
  ]);
});

function helperFixture() {
  const { runtime, home } = createFixture([
    {
      name: "auth-mcp",
      url: "https://auth.fixture.test/mcp",
      harnesses: ["claude"],
      headersHelper: "~/bin/auth-headers",
    },
  ]);

  const config = JSON.stringify({
    type: "http",
    url: "https://auth.fixture.test/mcp",
    headersHelper: join(home, "bin/auth-headers"),
  });

  runtime.replies.set("claude mcp get auth-mcp", {
    stdout: "auth-mcp:\n  Type: http\n  URL: https://auth.fixture.test/mcp\n",
  });

  return { runtime, home, add: `claude mcp add-json -s user auth-mcp ${config}` };
}

function writeClaudeConfig(home: string, headersHelper?: string): void {
  const entry = {
    type: "http",
    url: "https://auth.fixture.test/mcp",
    headersHelper: headersHelper || undefined,
  };

  writeFileSync(join(home, ".claude.json"), JSON.stringify({ mcpServers: { "auth-mcp": entry } }));
}

test("adds a Claude mcp with its expanded headers helper", () => {
  const { runtime, add } = helperFixture();
  runtime.fail("claude mcp get auth-mcp", "not found");
  runtime.allow(add);

  assert.equal(main([], runtime), 0);
  assert.deepEqual(runtime.calls, ["claude mcp get auth-mcp", add]);
});

test("keeps a Claude mcp whose headers helper already matches", () => {
  const { home, runtime } = helperFixture();
  writeClaudeConfig(home, join(home, "bin/auth-headers"));

  assert.equal(main([], runtime), 0);
  assert.deepEqual(runtime.calls, ["claude mcp get auth-mcp"]);
});

test("re-adds a Claude mcp whose config lacks its headers helper", () => {
  const { home, runtime, add } = helperFixture();
  writeClaudeConfig(home);
  const remove = "claude mcp remove -s user auth-mcp";
  runtime.allow(remove, add);

  assert.equal(main([], runtime), 0);
  assert.deepEqual(runtime.calls, ["claude mcp get auth-mcp", remove, add]);
});

const oauthMcp = {
  name: "oauth-mcp",
  url: "https://oauth.fixture.test/mcp",
  oauth: { clientId: "client-1", callbackPort: 8080 },
};

function savedOAuth(clientId: string, port: number) {
  const { home, runtime } = createFixture([oauthMcp]);
  runtime.replies.set("claude mcp get oauth-mcp", {
    stdout: "oauth-mcp:\n  Type: http\n  URL: https://oauth.fixture.test/mcp\n",
  });
  runtime.replies.set("codex mcp get oauth-mcp", {
    stdout: "oauth-mcp\n  url: https://oauth.fixture.test/mcp\n",
  });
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

  return runtime;
}

const claudeOAuthAdd = `mcp add-json -s user oauth-mcp ${JSON.stringify({
  type: "http",
  url: oauthMcp.url,
  oauth: oauthMcp.oauth,
})}`;

const codexOAuthAdd =
  'mcp add -c mcp_oauth_callback_url="http://localhost:8080/callback" oauth-mcp --url https://oauth.fixture.test/mcp --oauth-client-id client-1';

test("adds an OAuth mcp with its pre-registered client on both harnesses", () => {
  const { runtime } = createFixture([oauthMcp]);
  runtime.fail("claude mcp get oauth-mcp", "not found");
  runtime.fail("codex mcp get oauth-mcp", "not found");
  runtime.allow(`claude ${claudeOAuthAdd}`, `codex ${codexOAuthAdd}`);

  assert.equal(main([], runtime), 0);
  assert.deepEqual(runtime.argsFor("claude"), ["mcp get oauth-mcp", claudeOAuthAdd]);
  assert.deepEqual(runtime.argsFor("codex"), ["mcp get oauth-mcp", codexOAuthAdd]);
});

test("keeps an OAuth mcp whose saved client matches", () => {
  const runtime = savedOAuth("client-1", 8080);

  assert.equal(main([], runtime), 0);
  assert.deepEqual(runtime.argsFor("claude"), ["mcp get oauth-mcp"]);
  assert.deepEqual(runtime.argsFor("codex"), ["mcp get oauth-mcp"]);
});

test.each([
  ["client ID", "client-0", 8080],
  ["callback port", "client-1", 9090],
])("re-adds an OAuth mcp whose saved %s drifted", (_case, clientId, port) => {
  const runtime = savedOAuth(clientId, port);
  runtime.allow(
    "claude mcp remove -s user oauth-mcp",
    `claude ${claudeOAuthAdd}`,
    `codex ${codexOAuthAdd}`,
  );

  assert.equal(main([], runtime), 0);
  assert.deepEqual(runtime.argsFor("claude"), [
    "mcp get oauth-mcp",
    "mcp remove -s user oauth-mcp",
    claudeOAuthAdd,
  ]);
  assert.deepEqual(runtime.argsFor("codex"), ["mcp get oauth-mcp", codexOAuthAdd]);
});

test("downgrades a Codex add whose config landed before its login step failed", () => {
  const { runtime } = createFixture();
  runtime.fail("codex mcp get shared-mcp", "not found");
  runtime.replies.set(`codex ${codexAdd}`, () => {
    runtime.replies.set("codex mcp get shared-mcp", {
      stdout: "shared-mcp\n  url: https://mcp.fixture.test/mcp\n",
    });

    return { status: 1, stderr: "Error: timed out waiting for OAuth callback" };
  });

  assert.equal(main([], runtime), 0);
  assert.match(
    runtime.stdout.value,
    /Codex: shared-mcp is configured, but its login did not finish; run 'codex mcp login shared-mcp'/,
  );
});

test("narrows an MCP to its selected harnesses", () => {
  const { runtime } = createFixture();
  runtime.profile = "workstation personal";
  runtime.fail("claude mcp get personal-mcp", "not found");
  const add = "claude mcp add -t http -s user personal-mcp https://personal.fixture.test/mcp";
  runtime.allow(add);

  assert.equal(main(["--profile", "workstation personal"], runtime), 0);
  assert.deepEqual(
    runtime.calls.filter((call) => call.includes("personal-mcp")),
    ["claude mcp get personal-mcp", add],
  );
});

test("reports every failing command with a redacted diagnostic", () => {
  const { runtime } = createFixture();
  runtime.fail(`codex ${codexAdd}`, "connection refused\ntoken=stderr-secret");

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /MCP sync failed with 1 failure:/);
  assert.match(
    runtime.stderr.value,
    /Codex: mcp add shared-mcp --url https:\/\/mcp\.fixture\.test\/mcp \(exit 1\)/,
  );
  assert.match(runtime.stderr.value, /token=\[REDACTED\]/);
  assert.doesNotMatch(runtime.stderr.value, /stderr-secret/);
  assert.doesNotMatch(runtime.stdout.value, /Done\./);
});

test("prunes dropped mcps on present harnesses and defers absent ones until their CLI returns", () => {
  const { repoDir, home, runtime: withoutCodex } = createFixture();
  writeMcpLock(home, [{ name: "retired-mcp", harnesses: [...HARNESSES] }]);
  withoutCodex.allow(removeRetired);
  withoutCodex.installedCommands.delete("codex");
  assert.equal(main([], withoutCodex), 0);
  assert.deepEqual(withoutCodex.calls, [
    "claude mcp get shared-mcp",
    `claude ${claudeAdd}`,
    removeRetired,
  ]);
  assert.match(withoutCodex.stdout.value, /Skipping Codex MCPs: 'codex' is not installed/);
  assert.match(withoutCodex.stdout.value, /Skipping Codex MCP removal: 'codex' is not installed/);
  assert.deepEqual(JSON.parse(readFileSync(mcpLockPath(home), "utf8")), {
    version: 1,
    mcps: [
      { name: "shared-mcp", harnesses: ["claude"] },
      { name: "retired-mcp", harnesses: ["codex"] },
    ],
  });

  const withCodex = mcpRuntime(repoDir, home);
  withCodex.replies.set("claude mcp get shared-mcp", {
    stdout: "shared-mcp:\n  Type: http\n  URL: https://mcp.fixture.test/mcp\n",
  });
  withCodex.allow("codex mcp remove retired-mcp");
  assert.equal(main([], withCodex), 0);
  assert.deepEqual(withCodex.argsFor("claude"), ["mcp get shared-mcp"]);
  assert.deepEqual(withCodex.argsFor("codex"), [
    "mcp get shared-mcp",
    codexAdd,
    "mcp remove retired-mcp",
  ]);
  assert.deepEqual(JSON.parse(readFileSync(mcpLockPath(home), "utf8")), {
    version: 1,
    mcps: [{ name: "shared-mcp", harnesses: ["claude", "codex"] }],
  });
});

test("recover an added MCP after a later add fails and selection changes", () => {
  const { repoDir, home, runtime: first } = createFixture();
  first.fail("claude mcp get shared-mcp", 'No MCP server named "shared-mcp".');
  first.fail(`codex ${codexAdd}`, "failed");

  assert.equal(main([], first), 1);
  writeLayer(repoDir, "base", { mcps: [] });
  const retry = new FixtureRuntime(repoDir, home);
  retry.allow("claude mcp remove -s user shared-mcp");
  assert.equal(main([], retry), 0, retry.stderr.value);
  assert.deepEqual(retry.calls, ["claude mcp remove -s user shared-mcp"]);
});

const previous = {
  version: 1,
  mcps: [
    { name: "shared-mcp", harnesses: [...HARNESSES] },
    { name: "retired-mcp", harnesses: ["claude"] },
  ],
};

test("does not prune or advance ownership when an add fails", () => {
  const { home, runtime } = createFixture();
  writeMcpLock(home, previous.mcps);
  runtime.fail(`codex ${codexAdd}`, "add failed");

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /add failed/);
  assert.ok(!runtime.calls.some((call) => call.includes("retired-mcp")));
  assert.deepEqual(JSON.parse(readFileSync(mcpLockPath(home), "utf8")), previous);
});

test("does not advance ownership when a managed removal fails", () => {
  const { home, runtime } = createFixture();
  writeMcpLock(home, previous.mcps);
  runtime.fail(removeRetired, "remove failed");

  assert.equal(main([], runtime), 1);
  assert.ok(runtime.calls.includes(removeRetired));
  assert.deepEqual(JSON.parse(readFileSync(mcpLockPath(home), "utf8")), previous);
  assert.match(runtime.stderr.value, /MCP sync failed with 1 failure:/);
});

test.each([
  [
    "no explicit harness membership",
    { name: "shared-mcp" },
    /harnesses must be an explicit unique non-empty subset/,
  ],
  ["an unsafe name", { name: "../escape", harnesses: ["claude"] }, /must have a safe name/],
])("rejects an ownership lock entry with %s before changing mcps", (_case, entry, message) => {
  const { home, runtime } = createFixture();
  writeMcpLock(home, [entry]);

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /Invalid managed MCP lock/);
  assert.match(runtime.stderr.value, message);
  assert.deepEqual(runtime.calls, []);
});

function localMcp(runtime: FixtureRuntime, harnesses = [...HARNESSES]) {
  writeFileSync(
    join(runtime.repoDir, "agents/local.json"),
    JSON.stringify({
      mcps: [{ name: "machine-mcp", url: "https://machine.fixture.test/mcp", harnesses }],
    }),
    { mode: 0o600 },
  );

  if (harnesses.includes("claude")) {
    runtime.fail("claude mcp get machine-mcp", "not found");
    runtime.allow("claude mcp add -t http -s user machine-mcp https://machine.fixture.test/mcp");
  }

  if (harnesses.includes("codex")) {
    runtime.allow(
      "codex mcp get machine-mcp",
      "codex mcp add machine-mcp --url https://machine.fixture.test/mcp",
    );
  }
}

function machineHarnesses(home: string) {
  const lock = Schema.decodeSync(LockedMcps)(readFileSync(mcpLockPath(home), "utf8"));

  return lock.mcps.find((mcp) => mcp.name === "machine-mcp")?.harnesses;
}

test("another checkout without the overlay keeps overlay-owned mcps", () => {
  const { repoDir, home, runtime } = createFixture();
  localMcp(runtime);
  assert.equal(main([], runtime), 0);

  writeFileSync(join(repoDir, "agents/local.json"), '{"skills":[]}');
  const omitted = mcpRuntime(repoDir, home);
  assert.equal(main([], omitted), 0);
  assert.deepEqual(machineHarnesses(home), ["claude", "codex"]);

  const other = mcpRuntime(createFixture().repoDir, home);
  assert.equal(main([], other), 0);
  assert.deepEqual(machineHarnesses(home), ["claude", "codex"]);
});

test("a checkout selecting another checkout's overlay mcp keeps both harness sets", () => {
  const { home, runtime } = createFixture();
  localMcp(runtime, ["claude"]);
  assert.equal(main([], runtime), 0);

  const other = mcpRuntime(createFixture().repoDir, home);
  localMcp(other, ["codex"]);
  assert.equal(main([], other), 0);
  assert.deepEqual(machineHarnesses(home), ["claude", "codex"]);
});

test("personal profiles own Paper on all installed harnesses and remove it on profile change", () => {
  const { repoDir, home } = createFixture();
  const bin = join(home, ".paper/bin/paper");
  const add = [`claude mcp add -s user paper -- ${bin} mcp`, `codex mcp add paper -- ${bin} mcp`];
  const remove = ["claude mcp remove -s user paper", "codex mcp remove paper"];

  function sync(profile: string) {
    const runtime = mcpRuntime(repoDir, home);
    runtime.profile = profile;
    runtime.fail("claude mcp get paper", "not found");
    runtime.fail("claude mcp get personal-mcp", "not found");
    runtime.allow(
      "codex mcp get paper",
      ...add,
      ...remove,
      "claude mcp add -t http -s user personal-mcp https://personal.fixture.test/mcp",
      "claude mcp remove -s user personal-mcp",
    );

    assert.equal(main([], runtime), 0, runtime.stderr.value);

    return runtime.calls.filter((call) => call.split(" ").includes("paper"));
  }

  mkdirSync(join(home, ".paper/bin"), { recursive: true });
  writeFileSync(bin, "");

  writeMcpLock(home, [{ name: "paper", harnesses: ["opencode", "antigravity"] }]);
  assert.deepEqual(sync("workstation"), []);
  assert.deepEqual(
    sync("workstation personal").filter((call) => call.includes(" add ")),
    add,
  );
  assert.ok(sync("devbox personal").some((call) => call.includes("claude mcp add")));
  assert.deepEqual(sync("devbox"), remove);
});
