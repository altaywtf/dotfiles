import assert from "node:assert/strict";
import { Schema } from "effect";
import { chmodSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test, type TestContext } from "vite-plus/test";
import { runApply, temporaryRoot } from "./home-fixture.ts";

const decodeSettings = Schema.decodeSync(
  Schema.fromJsonString(Schema.Record(Schema.String, Schema.Json)),
);

const defaults = {
  model: "claude-opus-5-6[1m]",
  modelSettings: { "claude-opus-5-6": { effortLevel: "medium" } },
  effortLevel: "medium",
  outputStyle: "Concise",
  tui: "fullscreen",
  viewMode: "focus",
  showTurnDuration: false,
  awaySummaryEnabled: false,
  spinnerTipsEnabled: false,
  syncClaudeAiPlugins: false,
  autoMemoryEnabled: false,
  autoMemoryDirectory: "~/.claude/memory",
  attribution: { sessionUrl: false },
  permissions: { defaultMode: "auto" },
  env: {
    CLAUDE_CODE_ATTRIBUTION_HEADER: "0",
    CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY: "1",
    CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS: "1",
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
    CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL: "1",
    DISABLE_ERROR_REPORTING: "1",
    DISABLE_FEEDBACK_COMMAND: "1",
  },
};

function settings(t: TestContext, contents?: string) {
  const root = temporaryRoot(t);
  const path = join(root, "home/.claude/settings.json");

  if (contents !== undefined) {
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, contents, { mode: 0o600 });
  }

  const read = () => readFileSync(path, "utf8");

  const apply = async (profile = "workstation") => {
    await runApply(profile, root);
    assert.equal(statSync(path).mode & 0o777, 0o600);

    return decodeSettings(read());
  };

  return { path, read, apply, root };
}

test("a missing Claude settings file is created with the managed values", async (t) => {
  assert.deepEqual(await settings(t).apply(), defaults);
});

test("malformed Claude settings stop the apply and stay in place", async (t) => {
  const original = '{"env":';
  const { root, read } = settings(t, original);
  await assert.rejects(runApply("workstation", root), /fromJson|invalid character|unexpected end/i);
  assert.equal(read(), original);
});

test("Claude keeps unrelated settings and repairs permissions without rewriting stable bytes", async (t) => {
  const local = { theme: "dark", cleanupPeriodDays: 30 };

  const env = {
    KEEP: "yes",
    CLAUDE_CODE_DISABLE_1M_CONTEXT: "1",
    ENABLE_CLAUDEAI_MCP_SERVERS: "false",
  };

  const permissions = { allow: ["Read"] };

  const { path, read, apply } = settings(
    t,
    JSON.stringify({ ...local, env, permissions, syncClaudeAiPlugins: true }, null, 4),
  );

  chmodSync(path, 0o644);
  const written = await apply();
  assert.deepEqual(written, {
    ...defaults,
    ...local,
    env: { ...defaults.env, ...env },
    permissions: { ...defaults.permissions, ...permissions },
  });

  const mtime = () => statSync(path, { bigint: true }).mtimeNs;
  const first = read();
  const firstMtime = mtime();
  await apply();
  assert.equal(read(), first);
  assert.equal(mtime(), firstMtime);

  const reordered = `${JSON.stringify(Object.fromEntries(Object.entries(written).toReversed()))}\n`;
  writeFileSync(path, reordered);
  const reorderedMtime = mtime();
  await apply();
  assert.equal(read(), reordered);
  assert.equal(mtime(), reorderedMtime);
});

test("Claude overrides only the selected model's effort", async (t) => {
  const otherModels = {
    "claude-opus-5-5": { effortLevel: "low" },
    "claude-sonnet-5": { effortLevel: "low" },
  };

  const modelSettings = {
    "claude-opus-5-6": { effortLevel: "high", maxEffortLevel: "xhigh" },
    ...otherModels,
  };

  const { apply } = settings(t, JSON.stringify({ modelSettings }));
  assert.deepEqual(await apply(), {
    ...defaults,
    modelSettings: {
      "claude-opus-5-6": { effortLevel: "medium", maxEffortLevel: "xhigh" },
      ...otherModels,
    },
  });
});

test("Claude disables inline duplicates only for enabled marketplace plugins", async (t) => {
  const enabledPlugins = { "kit@kit": true, "other@other": false, "kept@inline": true };
  const { apply } = settings(t, JSON.stringify({ enabledPlugins }));
  assert.deepEqual(await apply(), {
    ...defaults,
    enabledPlugins: { ...enabledPlugins, "kit@inline": false },
  });
});

const personal = { ENABLE_CLAUDEAI_MCP_SERVERS: "false" };
const gateway = { baseUrl: "https://gateway.test/v1", keyCommand: "/bin/echo key" };

test("a personal workstation without a gateway keeps local environment settings", async (t) => {
  const { apply } = settings(t, '{"env":{"KEEP":"yes"}}');
  assert.deepEqual(await apply("workstation personal"), {
    ...defaults,
    env: { ...defaults.env, ...personal, KEEP: "yes" },
  });
});

test.for([
  { profile: "workstation", expected: {} },
  { profile: "base personal", expected: { env: personal } },
  {
    profile: "workstation personal",
    expected: {
      apiKeyHelper: gateway.keyCommand,
      env: { ...personal, ANTHROPIC_BASE_URL: "https://gateway.test" },
    },
  },
])("Claude gateway scope for $profile", async ({ profile, expected }, t) => {
  const { apply, root } = settings(t, '{"env":{"KEEP":"yes"}}');
  const config = join(root, "home/.config/dotfiles");
  mkdirSync(config, { recursive: true });
  writeFileSync(join(config, "gatewai.json"), JSON.stringify(gateway), { mode: 0o600 });
  assert.deepEqual(await apply(profile), {
    ...defaults,
    ...expected,
    env: { ...defaults.env, KEEP: "yes", ...expected.env },
  });
});
