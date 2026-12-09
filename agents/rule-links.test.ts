import assert from "node:assert/strict";
import {
  existsSync,
  realpathSync,
  mkdirSync,
  mkdtempSync,
  readlinkSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, test } from "vite-plus/test";

import { syncClaudeRules, syncGrokRules } from "./rule-links.ts";
import type { SyncFailure } from "./harness.ts";
import type { Runtime } from "./runtime.ts";

const roots: Array<string> = [];

afterEach(() => {
  for (const root of roots.splice(0)) {
    rmSync(root, { force: true, recursive: true });
  }
});

function fixture(rules: Record<string, string>) {
  const home = mkdtempSync(join(tmpdir(), "rule-links."));
  roots.push(home);

  const marketplace = join(home, ".claude/plugins/marketplaces/fixture");
  mkdirSync(join(marketplace, ".claude-plugin"), { recursive: true });
  writeFileSync(
    join(marketplace, ".claude-plugin/marketplace.json"),
    JSON.stringify({ plugins: [{ name: "kit", source: "./" }] }),
  );
  writeFileSync(
    join(home, ".claude/plugins/known_marketplaces.json"),
    JSON.stringify({ fixture: { installLocation: marketplace } }),
  );
  mkdirSync(join(marketplace, "rules"), { recursive: true });

  for (const [name, contents] of Object.entries(rules)) {
    writeFileSync(join(marketplace, "rules", name), contents);
  }

  const runtime: Runtime = {
    env: { HOME: home },
    stdout: { write: () => undefined },
    stderr: { write: () => undefined },
    commandExists: () => true,
    run: () => ({ status: 0, stdout: "", stderr: "" }),
  };

  return { home, marketplace, runtime };
}

const kit = [{ name: "kit", marketplaceId: "fixture" }];

test("links each plugin rule into the Claude rules directory", () => {
  const { home, marketplace, runtime } = fixture({
    "comms.md": "## Comms\n",
    "comms.mdc": "---\nalwaysApply: true\n---\n## Comms\n",
  });

  const failures: Array<SyncFailure> = [];

  syncClaudeRules(runtime, kit, failures);

  assert.deepEqual(failures, []);
  assert.equal(
    readlinkSync(join(home, ".claude/rules/kit-comms.md")),
    join(marketplace, "rules/comms.md"),
  );
  assert.equal(existsSync(join(home, ".claude/rules/kit-comms.mdc")), false);
});

test("removes links to rules a plugin no longer ships and keeps your own rules", () => {
  const { home, marketplace, runtime } = fixture({ "comms.md": "## Comms\n" });
  const rulesHome = join(home, ".claude/rules");
  mkdirSync(rulesHome, { recursive: true });
  symlinkSync(join(marketplace, "rules/gone.md"), join(rulesHome, "kit-gone.md"));
  writeFileSync(join(rulesHome, "mine.md"), "## Mine\n");
  const failures: Array<SyncFailure> = [];

  syncClaudeRules(runtime, kit, failures);
  syncClaudeRules(runtime, [], failures);

  assert.deepEqual(failures, []);
  assert.equal(existsSync(join(rulesHome, "kit-gone.md")), false);
  assert.equal(existsSync(join(rulesHome, "kit-comms.md")), false);
  assert.equal(existsSync(join(rulesHome, "mine.md")), true);
});

test("refuses to replace a rule file of your own", () => {
  const { home, runtime } = fixture({ "comms.md": "## Comms\n" });
  mkdirSync(join(home, ".claude/rules"), { recursive: true });
  writeFileSync(join(home, ".claude/rules/kit-comms.md"), "## Mine\n");
  const failures: Array<SyncFailure> = [];

  syncClaudeRules(runtime, kit, failures);

  assert.match(failures[0]?.diagnostic ?? "", /is not a link/);
});

function grokFixture(
  listed: (home: string) => { status: number; stdout?: string; stderr?: string },
) {
  const home = realpathSync(mkdtempSync(join(tmpdir(), "rule-links.")));
  roots.push(home);
  const plugin = join(home, ".grok/installed-plugins/kit-abc");
  mkdirSync(join(plugin, "rules"), { recursive: true });
  writeFileSync(join(plugin, "rules/comms.md"), "## Comms\n");
  const output: Array<string> = [];

  const runtime: Runtime = {
    env: { HOME: home },
    stdout: { write: (message: string) => void output.push(message) },
    stderr: { write: () => undefined },
    commandExists: (command) => command === "grok",
    run: () => ({ stdout: "", stderr: "", ...listed(home) }),
  };

  return { home, plugin, runtime, output };
}

test("keeps existing Grok rule links while a selected plugin is not installed", () => {
  const { home, plugin, runtime } = grokFixture((root) => ({
    status: 0,
    stdout: JSON.stringify([{ name: "kit", path: join(root, ".grok/installed-plugins/kit-abc") }]),
  }));

  const failures: Array<SyncFailure> = [];
  syncGrokRules(runtime, [{ name: "kit" }], failures);
  const rulesHome = join(home, ".grok/rules");
  symlinkSync(join(plugin, "rules/old.md"), join(rulesHome, "gone-old.md"));

  syncGrokRules(runtime, [{ name: "kit" }, { name: "gone" }], failures);

  assert.deepEqual(failures, []);
  assert.equal(readlinkSync(join(rulesHome, "kit-comms.md")), join(plugin, "rules/comms.md"));
  assert.equal(readlinkSync(join(rulesHome, "gone-old.md")), join(plugin, "rules/old.md"));
});

test("keeps a relative Grok rule link of your own", () => {
  const { home, runtime } = grokFixture((root) => ({
    status: 0,
    stdout: JSON.stringify([{ name: "kit", path: join(root, ".grok/installed-plugins/kit-abc") }]),
  }));

  const rulesHome = join(home, ".grok/rules");
  mkdirSync(rulesHome, { recursive: true });
  symlinkSync("./mine-source.md", join(rulesHome, "mine.md"));
  const failures: Array<SyncFailure> = [];
  const cwd = process.cwd();
  process.chdir(join(home, ".grok/installed-plugins/kit-abc"));

  try {
    syncGrokRules(runtime, [{ name: "kit" }], failures);
  } finally {
    process.chdir(cwd);
  }

  assert.deepEqual(failures, []);
  assert.equal(readlinkSync(join(rulesHome, "mine.md")), "./mine-source.md");
});

test("redacts the Grok plugin list error", () => {
  const { runtime } = grokFixture(() => ({
    status: 1,
    stderr: "fetch https://user:hunter2@example.test failed", // trufflehog:ignore
  }));

  const failures: Array<SyncFailure> = [];
  syncGrokRules(runtime, [{ name: "kit" }], failures);

  assert.match(failures[0]?.summary ?? "", /exit 1/);
  assert.doesNotMatch(failures[0]?.diagnostic ?? "", /hunter2/);
});
