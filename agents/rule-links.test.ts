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

test("links each plugin rule into the Claude rules directory", () => {
  const { home, marketplace, runtime } = fixture({ "comms.md": "## Comms\n" });

  const failures: Array<SyncFailure> = [];

  syncClaudeRules(runtime, kit, failures);

  assert.deepEqual(failures, []);
  assert.equal(
    readlinkSync(join(home, ".claude/rules/kit-comms.md")),
    join(marketplace, "rules/comms.md"),
  );
});

test("retains an unverified stale link and local rules", () => {
  const { home, marketplace, runtime } = fixture({ "comms.md": "## Comms\n" });
  const rulesHome = join(home, ".claude/rules");
  mkdirSync(rulesHome, { recursive: true });
  symlinkSync(join(marketplace, "rules/gone.md"), join(rulesHome, "kit-gone.md"));
  writeFileSync(join(rulesHome, "mine.md"), "## Mine\n");
  const failures: Array<SyncFailure> = [];

  syncClaudeRules(runtime, kit, failures, "adopt");
  syncClaudeRules(runtime, [], failures);

  assert.deepEqual(failures, []);
  assert.equal(readlinkSync(join(rulesHome, "kit-gone.md")), join(marketplace, "rules/gone.md"));
  assert.equal(existsSync(join(rulesHome, "mine.md")), true);
});

test("removes a verified link when its plugin is deselected", () => {
  const { home, marketplace, runtime } = fixture({ "comms.md": "## Comms\n" });
  const rulesHome = join(home, ".claude/rules");
  mkdirSync(rulesHome, { recursive: true });
  symlinkSync(join(marketplace, "rules/comms.md"), join(rulesHome, "kit-comms.md"));
  const failures: Array<SyncFailure> = [];
  syncClaudeRules(runtime, kit, failures, "adopt");
  assert.deepEqual(readdirSync(rulesHome), ["kit-comms.md"]);
  syncClaudeRules(runtime, [], failures);
  assert.deepEqual(failures, []);
  assert.deepEqual(readdirSync(rulesHome), []);
});

test("refuses to replace a rule file of your own", () => {
  const { home, runtime } = fixture({ "comms.md": "## Comms\n" });
  mkdirSync(join(home, ".claude/rules"), { recursive: true });
  writeFileSync(join(home, ".claude/rules/kit-comms.md"), "## Mine\n");
  const failures: Array<SyncFailure> = [];

  syncClaudeRules(runtime, kit, failures);

  assert.match(failures[0]?.diagnostic ?? "", /is not a link/);
});

test("a conflicting rule leaves the old links in place until the whole plan is valid", () => {
  const { home, marketplace, runtime } = fixture({ "a.md": "new", "z.md": "conflict" });
  const rules = join(home, ".claude/rules");
  mkdirSync(rules, { recursive: true });
  const old = join(marketplace, "old.md");
  writeFileSync(old, "old");
  const first = join(rules, "kit-a.md");
  const retired = join(rules, "retired.md");
  symlinkSync(old, first);
  symlinkSync(old, retired);
  const conflict = join(rules, "kit-z.md");
  writeFileSync(conflict, "mine");
  const failures: Array<SyncFailure> = [];
  syncClaudeRules(runtime, kit, failures);
  assert.match(failures[0]?.diagnostic ?? "", /is not a link/);
  assert.equal(readlinkSync(first), old);
  assert.equal(readlinkSync(retired), old);

  rmSync(conflict);
  syncClaudeRules(runtime, kit, failures);
  assert.equal(failures.length, 1);
  assert.equal(readlinkSync(first), old);
  assert.deepEqual(readdirSync(rules).sort(), ["kit-a.md", "kit-z.md", "retired.md"]);
});
