import assert from "node:assert/strict";
import { chmodSync, mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { Schema } from "effect";
import { test } from "vite-plus/test";

import { syncOpenCode } from "./opencode.ts";
import { main } from "./doctor.ts";
import { writeLayer } from "./layer-fixture.ts";
import { agentDirectories, FixtureRuntime, type Reply } from "./runtime-fixture.ts";

const parseReport = Schema.decodeSync(
  Schema.fromJsonString(
    Schema.Struct({
      profile: Schema.String,
      failed: Schema.Finite,
      findings: Schema.Array(
        Schema.Struct({
          harness: Schema.String,
          check: Schema.String,
          status: Schema.String,
          detail: Schema.String,
          repair: Schema.optionalKey(Schema.String),
        }),
      ),
    }),
  ),
);

function doctorRuntime(repoDir: string, home: string, replies = healthy) {
  const runtime = new FixtureRuntime(repoDir, home, ["claude", "codex", "sh", "opencode"]);
  runtime.env.PWD = "/fixture/project";

  for (const [command, reply] of replies) {
    runtime.replies.set(command, reply);
  }

  return runtime;
}

function createFixture() {
  const { repoDir, home } = agentDirectories();
  syncOpenCode(doctorRuntime(repoDir, home), "workstation", []);

  writeLayer(repoDir, "base", {
    mcps: [{ name: "shared-mcp", url: "https://mcp.fixture.test/mcp" }],
  });

  return { repoDir, home };
}

const servicePs = "ps eww -o command= -p 4242";

const healthy = new Map<string, Reply>([
  ["opencode --version", { stdout: "opencode v2.6.6" }],
  ["opencode api get /api/info", { stdout: '{"version":"2.6.6","pid":4242}' }],
  ["claude --version", { stdout: "2.1.355 (Claude Code)" }],
  [
    servicePs,
    {
      stdout:
        "opencode serve --service TOKEN=private-value OPENCODE_CLAUDE_PATH=/fixture/App Support/claude PATH=/usr/bin\n",
    },
  ],
  ["/fixture/App Support/claude --version", { stdout: "2.1.355 (Claude Code)" }],
  ["claude auth status --json", { stdout: '{"loggedIn":true}' }],
  ["codex login status", { stderr: "Logged in using ChatGPT" }],
  ["opencode auth list --format json", { stdout: '[{"id":"example","connections":[{}]}]' }],
  [
    "opencode api get /api/model",
    {
      stdout: '{"data":[{"enabled":true,"providerID":"example","status":"active","type":"chat"}]}',
    },
  ],
  ["opencode service status", { stdout: "http://127.0.0.1:49374" }],
  ["opencode api get /api/mcp", { stdout: '{"data":[]}' }],
  [
    "claude mcp get shared-mcp",
    { stdout: "shared-mcp:\n  Status: ✔ Connected\n  URL: https://mcp.fixture.test/mcp\n" },
  ],
  [
    "codex mcp list --json",
    { stdout: JSON.stringify([{ name: "shared-mcp", auth_status: "o_auth" }]) },
  ],
]);

test("uses one Codex inventory per run, including failed reads", () => {
  const { repoDir, home } = createFixture();
  const names = ["first", "second"];
  writeLayer(repoDir, "base", {
    mcps: names.map((name) => ({
      name,
      url: `https://${name}.fixture.test`,
      harnesses: ["codex"],
    })),
  });
  const command = "codex mcp list --json";

  for (const stdout of [
    JSON.stringify(names.map((name) => ({ name, auth_status: "oauth" }))),
    "private-value",
  ]) {
    const replies = new Map(healthy);
    replies.set(command, { stdout });
    const runtime = doctorRuntime(repoDir, home, replies);
    main(["--json"], runtime);

    const rows = parseReport(runtime.stdout.value).findings.filter(
      (row) => row.harness === "codex" && names.includes(row.check),
    );

    assert.deepEqual(
      rows.map((row) => row.status),
      stdout === "private-value" ? ["failed", "failed"] : ["unknown", "unknown"],
    );
    assert.equal(runtime.calls.filter((call) => call === command).length, 1);
    assert.doesNotMatch(runtime.stdout.value, /private-value/);
  }
});

test("checks the managed relay from home and rejects disabled, redirected or silent servers", () => {
  const { repoDir, home } = createFixture();
  const command = join(home, ".paper/bin/paper");
  const transport = { type: "stdio", command, args: ["mcp"] };
  mkdirSync(join(home, ".paper/bin"), { recursive: true });
  writeFileSync(join(home, ".paper/bin/paper"), "");

  const ready = JSON.stringify({
    jsonrpc: "2.0",
    id: 1,
    result: { serverInfo: { name: "paper-desktop" }, capabilities: { tools: {} } },
  });

  for (const [enabled, target, response, expected] of [
    [true, transport, ready, "ok"],
    [false, transport, ready, "failed"],
    [true, { ...transport, command: "/other" }, ready, "failed"],
    [true, transport, "", "failed"],
    [true, transport, '{"id":1,"error":{"message":"private-value"}}', "failed"],
  ] as const) {
    const replies = new Map(healthy);
    replies.set("codex mcp list --json", {
      stdout: JSON.stringify([
        { name: "paper", enabled, transport: target, auth_status: "unsupported" },
      ]),
    });
    replies.set("claude mcp get paper", { stdout: "Status: ✔ Connected" });
    replies.set(`${command} mcp`, { stdout: response });
    const runtime = doctorRuntime(repoDir, home, replies);
    runtime.profile = "devbox personal";
    main(["--json"], runtime);
    const rows = parseReport(runtime.stdout.value).findings.filter((row) => row.check === "paper");
    assert.equal(rows.find((row) => row.harness === "codex")?.status, expected);
    assert.equal(runtime.cwd.get("claude mcp get paper"), home);
    assert.equal(runtime.calls.includes(`${command} mcp`), enabled && target.command === command);
    assert.doesNotMatch(runtime.stdout.value, /private-value/);
  }
});

test("distinguishes unknown sessions from verified connections and exits 0", () => {
  const { repoDir, home } = createFixture();
  const runtime = doctorRuntime(repoDir, home);
  assert.equal(main([], runtime), 0);
  assert.match(runtime.stdout.value, /^ok +Claude Code: shared-mcp - connected$/m);
  assert.match(runtime.stdout.value, /^\? +Codex: shared-mcp - o_auth/m);
  assert.match(runtime.stdout.value, /1 unverified/);
  assert.doesNotMatch(runtime.stdout.value, /repair:/);
});

test("names the login command for each expired harness and exits 1", () => {
  const { repoDir, home } = createFixture();
  const replies = new Map(healthy);
  replies.set("claude mcp get shared-mcp", {
    stdout: "shared-mcp:\n  Status: ! Needs authentication\n",
  });
  const runtime = doctorRuntime(repoDir, home, replies);
  assert.equal(main([], runtime), 1);
  assert.match(
    runtime.stdout.value,
    /^LOGIN +Claude Code: shared-mcp[^\n]*\n +repair: claude mcp login shared-mcp$/m,
  );
  assert.match(runtime.stdout.value, /1 need attention/);
});

test("skips harnesses that are not installed", () => {
  const { repoDir, home } = createFixture();
  const runtime = doctorRuntime(repoDir, home);
  runtime.installedCommands.delete("codex");
  assert.equal(main([], runtime), 0);
  assert.match(runtime.stdout.value, /Skipping Codex: 'codex' is not installed/);
});

function writeHelperManifest(repoDir: string): void {
  writeLayer(repoDir, "base", {
    mcps: [
      {
        name: "shared-mcp",
        url: "https://mcp.fixture.test/mcp",
        harnesses: ["claude"],
        headersHelper: "~/bin/auth-headers",
      },
    ],
  });
}

test("reports a missing headers helper before probing Claude", () => {
  const { repoDir, home } = createFixture();
  writeHelperManifest(repoDir);
  const runtime = doctorRuntime(repoDir, home);
  assert.equal(main([], runtime), 1);
  assert.ok(!runtime.calls.includes("claude mcp get shared-mcp"));
  assert.match(
    runtime.stdout.value,
    /Claude Code: shared-mcp - headers helper [^\n]*bin\/auth-headers is missing\n +repair: create an executable/,
  );
});

test("reports a connected mcp through its configured headers helper", () => {
  const { repoDir, home } = createFixture();
  writeHelperManifest(repoDir);
  const helper = join(home, "bin/auth-headers");
  mkdirSync(dirname(helper), { recursive: true });
  writeFileSync(helper, "#!/bin/sh\n");
  chmodSync(helper, 0o700);
  writeFileSync(
    join(home, ".claude.json"),
    JSON.stringify({ mcpServers: { "shared-mcp": { headersHelper: helper } } }),
  );
  const runtime = doctorRuntime(repoDir, home);
  assert.equal(main([], runtime), 0);
  assert.match(runtime.stdout.value, /Claude Code: shared-mcp - connected via headers helper/);
});

test("a stopped service fails without launching an API probe or leaking child output", () => {
  const { repoDir, home } = createFixture();
  const replies = new Map(healthy);
  replies.set("opencode service status", { stdout: "stopped" });
  replies.set("claude mcp get shared-mcp", { status: 1, stderr: "private-value" });
  const runtime = doctorRuntime(repoDir, home, replies);
  assert.equal(main(["--json"], runtime), 1);
  assert.doesNotMatch(runtime.stdout.value, /private-value/);
  const report = parseReport(runtime.stdout.value);
  assert.equal(report.profile, "workstation");
  assert.equal(report.findings.find((item) => item.check === "server")?.status, "failed");
  assert.equal(report.failed, 2);
  assert.ok(!runtime.calls.includes("opencode api get /api/mcp"));
});

test("a stopped devbox server uses the installed user unit for recovery", () => {
  const { repoDir, home } = createFixture();
  const replies = new Map(healthy);
  replies.set("opencode service status", { stdout: "stopped" });
  const custom = join(home, "custom");
  const start = "systemctl --user start dotfiles-opencode.service";
  const fallback = "opencode service start";

  for (const [state, config, installed, expected] of [
    ["not-found", "", false, fallback],
    ["loaded", "", true, start],
    [undefined, "", true, fallback],
    ["loaded", custom, false, start],
    ["unreachable", custom, true, start],
    ["not-found", custom, true, fallback],
  ] as const) {
    const runtime = doctorRuntime(repoDir, home, replies);
    runtime.profile = "devbox personal";
    runtime.env.XDG_CONFIG_HOME = config;

    if (state) {
      runtime.installedCommands.add("systemctl");
      runtime.replies.set(
        "systemctl --user show --property=LoadState --value dotfiles-opencode.service",
        {
          status: state === "unreachable" ? 1 : 0,
          stdout: state,
        },
      );
    }

    if (installed) {
      const unit = join(config || join(home, ".config"), "systemd/user/dotfiles-opencode.service");
      mkdirSync(dirname(unit), { recursive: true });
      writeFileSync(unit, "[Service]\n");
    }

    main(["--json"], runtime);
    assert.equal(openCodeRow(runtime, "server")?.repair, expected);
  }
});

test("OpenCode checks managed servers even when live responses include other servers", () => {
  const { repoDir, home } = createFixture();
  const replies = new Map(healthy);
  replies.set("opencode api get /api/mcp", {
    stdout: JSON.stringify({
      data: [{ name: "other", status: { status: "failed", error: "private-value" } }],
    }),
  });
  const runtime = doctorRuntime(repoDir, home, replies);
  assert.equal(main(["--json"], runtime), 0);
  assert.doesNotMatch(runtime.stdout.value, /other|private-value/);
});

test("an installed on-demand browser can be idle without hiding a disconnected extension", () => {
  const { repoDir, home } = createFixture();
  const replies = new Map(healthy);
  const browse = join(home, ".local/bin/browse");
  mkdirSync(join(home, ".local/bin"), { recursive: true });
  writeFileSync(browse, "");

  function check(stdout: string) {
    replies.set(`${browse} status --json`, { stdout });
    const runtime = doctorRuntime(repoDir, home, replies);
    syncOpenCode(runtime, runtime.profile, []);
    runtime.stdout.value = "";
    main(["--json"], runtime);

    return parseReport(runtime.stdout.value).findings.find((row) => row.check === "browser")
      ?.status;
  }

  assert.equal(check('{"setup":{"installed":true},"relay":{"running":false}}'), "ok");
  assert.equal(check('{"connected":false}'), "failed");
  assert.equal(check('{"relay":{"running":false}}'), "failed");
});

test("reports managed OpenCode auth failures and missing servers without leaking provider errors", () => {
  const { repoDir, home } = createFixture();
  const replies = new Map(healthy);
  replies.set("opencode api get /api/mcp", {
    stdout: JSON.stringify({
      data: [{ name: "paper", status: { status: "needs_auth", error: "private-value" } }],
    }),
  });
  const runtime = doctorRuntime(repoDir, home, replies);
  runtime.allow(`${home}/.local/bin/browse status --json`, "claude mcp get paper");
  runtime.profile = "workstation personal";
  mkdirSync(join(home, ".local/bin"), { recursive: true });
  writeFileSync(join(home, ".local/bin/browse"), "");
  mkdirSync(join(home, ".paper/bin"), { recursive: true });
  writeFileSync(join(home, ".paper/bin/paper"), "");
  syncOpenCode(runtime, runtime.profile, []);
  runtime.stdout.value = "";
  assert.equal(main(["--json"], runtime), 1);
  assert.doesNotMatch(runtime.stdout.value, /private-value/);

  const findings = parseReport(runtime.stdout.value).findings.filter(
    (row) => row.harness === "opencode",
  );

  assert.ok(findings.some((row) => row.check === "paper" && row.status === "needs_login"));
  assert.ok(findings.some((row) => row.check === "browse" && row.detail === "missing"));
});

test("distinguishes credentials from enabled models without disclosing account data", () => {
  const { repoDir, home } = createFixture();
  const replies = new Map(healthy);
  replies.set("opencode auth list --format json", {
    stdout: '[{"id":"mcp_abc","connections":[{"label":"private-value"}]}]',
  });
  replies.set("opencode api get /api/model", {
    stdout:
      '{"data":[{"enabled":false,"providerID":"example","status":"active"},{"enabled":true,"providerID":"example","status":"deprecated"}]}',
  });
  replies.set("claude auth status --json", {
    status: 1,
    stdout: '{"loggedIn":false,"email":"private-value"}',
  });
  replies.set("codex login status", { status: 1, stderr: "Not logged in" });
  const runtime = doctorRuntime(repoDir, home, replies);
  assert.equal(main(["--json"], runtime), 1);
  assert.doesNotMatch(runtime.stdout.value, /private-value/);
  const { findings } = parseReport(runtime.stdout.value);
  assert.deepEqual(
    findings
      .filter((row) => row.status === "needs_login")
      .map((row) => row.harness)
      .sort(),
    ["claude", "codex"],
  );
  assert.equal(openCodeRow(runtime, "credentials")?.status, "unknown");
  assert.ok(findings.some((row) => row.check === "models" && row.status === "failed"));
});

test("compares live skills with the checkout without printing skill text", () => {
  const { repoDir, home } = createFixture();

  const plugin = {
    marketplace: "fixture/kit",
    marketplaceId: "fixture",
    name: "kit",
    harnesses: ["claude", "opencode"] as const,
  };

  const source = join(home, ".claude/plugins/marketplaces/fixture");
  const entry = "skills/demo/SKILL.md";

  const content =
    "---\nname: demo\ndescription: Demo\ndisable-model-invocation: true\n---\nprivate body";

  mkdirSync(join(source, "skills/demo"), { recursive: true });
  writeFileSync(join(source, entry), content);
  mkdirSync(join(source, ".claude-plugin"));
  writeFileSync(
    join(source, ".claude-plugin/marketplace.json"),
    JSON.stringify({ plugins: [{ name: "kit", source: "./" }] }),
  );
  writeFileSync(
    join(home, ".claude/plugins/known_marketplaces.json"),
    JSON.stringify({ fixture: { installLocation: source } }),
  );
  writeLayer(repoDir, "base", { plugins: [plugin] });
  const replies = new Map(healthy);
  replies.set("opencode api get /api/skill", {
    stdout: JSON.stringify({
      data: [
        {
          path: join(source, entry),
          name: "demo",
          description: "Demo",
          content: "private body\n",
          autoinvoke: false,
        },
      ],
    }),
  });
  const runtime = doctorRuntime(repoDir, home, replies);
  syncOpenCode(runtime, "workstation", [plugin]);
  runtime.stdout.value = "";
  assert.equal(main(["--json"], runtime), 0);
  const before = parseReport(runtime.stdout.value).findings;
  assert.ok(before.some((row) => row.check === "skills" && row.status === "ok"));

  writeFileSync(join(source, entry), content.replace("Demo", "private revision"));
  runtime.stdout.value = "";
  assert.equal(main(["--json"], runtime), 1);
  const after = parseReport(runtime.stdout.value).findings;
  assert.ok(
    after.some(
      (row) => row.harness === "opencode" && row.check === "skills" && row.status === "failed",
    ),
  );
  assert.doesNotMatch(runtime.stdout.value, /private body|private revision/);

  replies.set("opencode api get /api/skill", { stdout: "private malformed response" });
  const malformed = doctorRuntime(repoDir, home, replies);
  assert.equal(main(["--json"], malformed), 0);

  const unknown = parseReport(malformed.stdout.value).findings.filter(
    (row) => row.status === "unknown",
  );

  assert.ok(unknown.some((row) => row.check === "skills"));
  assert.doesNotMatch(malformed.stdout.value, /private malformed response/);
});

function openCodeRow(runtime: FixtureRuntime, check: string) {
  return parseReport(runtime.stdout.value).findings.find(
    (row) => row.harness === "opencode" && row.check === check,
  );
}

test("reports a service that still launches an older Claude Code from its own PATH", () => {
  const { repoDir, home } = createFixture();
  const pinned = join(home, "installs/claude-code/2.1.353");
  mkdirSync(pinned, { recursive: true });
  writeFileSync(join(pinned, "claude"), "");
  chmodSync(join(pinned, "claude"), 0o755);
  const replies = new Map(healthy);
  replies.set(servicePs, {
    stdout: `opencode serve --service TOKEN=private-value PATH=${join(home, "absent")}:${pinned}:/usr/bin HOME=${home}\n`,
  });
  replies.set(`${pinned}/claude --version`, { stdout: "2.1.353 (Claude Code)" });
  const stale = doctorRuntime(repoDir, home, replies);
  assert.equal(main(["--json"], stale), 1);
  assert.deepEqual(openCodeRow(stale, "claude version"), {
    harness: "opencode",
    check: "claude version",
    status: "failed",
    detail: "service uses 2.1.353; 2.1.355 is installed",
    repair: "Quit and reopen OpenCode when idle",
  });
  assert.equal(openCodeRow(stale, "version")?.status, "ok");
  assert.doesNotMatch(stale.stdout.value, /private-value/);

  replies.set(servicePs, { stdout: "opencode serve --service\n" });
  const hidden = doctorRuntime(repoDir, home, replies);
  assert.equal(main(["--json"], hidden), 0);
  assert.equal(openCodeRow(hidden, "claude version")?.status, "unknown");
});

test("reports a running OpenCode service that is older than the installed one", () => {
  const { repoDir, home } = createFixture();
  const replies = new Map(healthy);
  replies.set("opencode --version", { stdout: "opencode v2.6.7" });
  const runtime = doctorRuntime(repoDir, home, replies);
  assert.equal(main(["--json"], runtime), 1);
  assert.equal(openCodeRow(runtime, "version")?.detail, "service uses 2.6.6; 2.6.7 is installed");
});

test("checks default and extra Claude logins over SSH and locally", () => {
  const { repoDir, home } = createFixture();
  mkdirSync(join(home, ".config/dotfiles"), { recursive: true });
  writeFileSync(
    join(home, ".config/dotfiles/opencode.json"),
    '{"claudeConfigDirs":["~/.claude","~/.claude-other"]}',
    { mode: 0o600 },
  );
  const check = "claude account ~/.claude-other";
  const status = `${join(home, ".claude-other")} claude auth status --json`;

  const probe = (loggedIn: boolean, ssh?: string) => {
    const replies = new Map(healthy);
    const reply = { status: loggedIn ? 0 : 1, stdout: JSON.stringify({ loggedIn }) };
    replies.set(status, reply);
    replies.set("claude auth status --json", reply);
    const runtime = doctorRuntime(repoDir, home, replies);
    runtime.profile = "workstation personal";
    runtime.env.SSH_CONNECTION = ssh;
    syncOpenCode(runtime, runtime.profile, []);
    runtime.stdout.value = "";
    const exit = main(["--json"], runtime);

    const login = parseReport(runtime.stdout.value).findings.find(
      (row) => row.harness === "claude" && row.check === "login",
    );

    const extra = openCodeRow(runtime, check);
    assert.equal(login?.status, extra?.status);
    assert.equal(login?.detail, extra?.detail);
    assert.equal(exit, login?.status === "needs_login" ? 1 : 0);
    assert.equal(login?.repair, login?.status === "needs_login" ? "claude auth login" : undefined);

    return login?.status;
  };

  assert.equal(probe(true), "ok");
  assert.equal(probe(true, "client server"), "ok");
  assert.equal(probe(false), "needs_login");
  assert.equal(
    probe(false, "client server"),
    process.platform === "darwin" ? "unknown" : "needs_login",
  );
});
