import assert from "node:assert/strict";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readlinkSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, test } from "vite-plus/test";

import { syncClaudeRules } from "./rule-links.ts";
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

const rulesOf = (home: string) => join(home, ".claude/rules");

test("replaces file links from earlier syncs with one folder link per plugin", () => {
  const { home, marketplace, runtime } = fixture({ "comms.md": "## Comms\n" });
  const rules = rulesOf(home);
  mkdirSync(rules, { recursive: true });
  symlinkSync(join(marketplace, "rules/comms.md"), join(rules, "kit-comms.md"));
  symlinkSync(join(marketplace, "rules/gone.md"), join(rules, "kit-gone.md"));
  writeFileSync(join(rules, "mine.md"), "## Mine\n");
  symlinkSync(join(marketplace, "rules/comms.md"), join(rules, "my-rule.md"));
  const failures: Array<SyncFailure> = [];

  syncClaudeRules(runtime, kit, failures);
  syncClaudeRules(runtime, kit, failures);

  assert.deepEqual(failures, []);
  assert.deepEqual(readdirSync(rules).sort(), ["kit@fixture", "mine.md", "my-rule.md"]);
  assert.equal(readlinkSync(join(rules, "kit@fixture")), join(marketplace, "rules"));

  syncClaudeRules(runtime, [], failures);
  assert.deepEqual(readdirSync(rules).sort(), ["mine.md", "my-rule.md"]);
  assert.equal(existsSync(join(marketplace, "rules/comms.md")), true);
});

test("a missing marketplace checkout keeps the current links", () => {
  const { home, marketplace, runtime } = fixture({ "comms.md": "## Comms\n" });
  const link = join(rulesOf(home), "kit@fixture");
  const failures: Array<SyncFailure> = [];
  syncClaudeRules(runtime, kit, failures);
  assert.deepEqual(failures, []);

  rmSync(marketplace, { recursive: true });
  syncClaudeRules(runtime, kit, failures);
  assert.deepEqual(failures, []);
  assert.equal(readlinkSync(link), join(marketplace, "rules"));
});

test("a conflict with your own files changes nothing", () => {
  const { home, marketplace, runtime } = fixture({ "comms.md": "## Comms\n" });
  const rules = rulesOf(home);
  const old = join(rules, "kit-comms.md");
  mkdirSync(join(rules, "kit@fixture"), { recursive: true });
  symlinkSync(join(marketplace, "rules/comms.md"), old);
  const failures: Array<SyncFailure> = [];

  syncClaudeRules(runtime, kit, failures);
  assert.match(failures[0]?.diagnostic ?? "", /is not a link/);

  rmSync(join(rules, "kit@fixture"), { recursive: true });
  symlinkSync(home, join(rules, "kit@fixture"));
  syncClaudeRules(runtime, kit, failures);
  assert.match(failures[1]?.diagnostic ?? "", /remove it to link/);
  assert.equal(readlinkSync(join(rules, "kit@fixture")), home);
  assert.equal(existsSync(old), true);
});
