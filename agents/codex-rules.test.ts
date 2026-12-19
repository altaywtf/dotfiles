import assert from "node:assert/strict";
import {
  chmodSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, test } from "vite-plus/test";

import { syncCodexRules } from "./codex-rules.ts";
import type { SyncFailure } from "./harness.ts";
import type { Runtime } from "./runtime.ts";

const roots: Array<string> = [];

afterEach(() => {
  for (const root of roots.splice(0)) {
    rmSync(root, { force: true, recursive: true });
  }
});

type Installed = {
  name: string;
  marketplaceName: string;
  rules: Record<string, string>;
  version?: string;
};

function fixture(installed: ReadonlyArray<Installed>, codex = true) {
  const home = mkdtempSync(join(tmpdir(), "codex-rules."));
  roots.push(home);

  for (const plugin of installed) {
    const rules = join(
      home,
      ".codex/plugins/cache",
      plugin.marketplaceName,
      plugin.name,
      "1.0.0",
      "rules",
    );

    mkdirSync(rules, { recursive: true });

    for (const [name, contents] of Object.entries(plugin.rules)) {
      writeFileSync(join(rules, name), contents);
    }
  }

  const list = JSON.stringify({
    available: [],
    installed: installed.map((plugin) => ({
      name: plugin.name,
      marketplaceName: plugin.marketplaceName,
      version: plugin.version ?? "1.0.0",
      installed: true,
    })),
  });

  const runtime: Runtime = {
    env: { HOME: home },
    stdout: { write: () => undefined },
    stderr: { write: () => undefined },
    commandExists: (command) => codex && command === "codex",
    run: () => ({ status: 0, stdout: list, stderr: "" }),
  };

  return { home, runtime, target: join(home, ".codex/AGENTS.md") };
}

const kit: Installed = {
  name: "kit",
  marketplaceName: "kit-market",
  rules: {
    "b-delivery.md": "## Delivery\n\nShip it.\n",
    "a-comms.md": "---\r\ndescription: Comms\r\n---\r\n\r\n## Comms\r\n",
  },
};

const extra: Installed = {
  name: "extra",
  marketplaceName: "extra-market",
  rules: { "extra.md": "## Extra\n" },
};

test("composes rules from the selected Codex plugins in manifest order", () => {
  const { runtime, target } = fixture([kit, extra]);
  const failures: Array<SyncFailure> = [];

  syncCodexRules(
    runtime,
    [
      { name: "extra", marketplaceId: "extra-market" },
      { name: "kit", marketplaceId: "kit-market" },
    ],
    failures,
  );

  assert.deepEqual(failures, []);
  assert.equal(readFileSync(target, "utf8"), "## Extra\n\n## Comms\n\n## Delivery\n\nShip it.\n");
  assert.equal(lstatSync(target).mode & 0o777, 0o600);
});

test("leaves out installed plugins that are not selected for Codex", () => {
  const { runtime, target } = fixture([kit, extra]);
  const failures: Array<SyncFailure> = [];

  syncCodexRules(runtime, [{ name: "extra", marketplaceId: "extra-market" }], failures);

  assert.deepEqual(failures, []);
  assert.equal(readFileSync(target, "utf8"), "## Extra\n");
});

test("preserves a conflicting file or link at the rules path", () => {
  for (const conflict of ["file", "broken link"] as const) {
    const { home, runtime, target } = fixture([extra]);
    mkdirSync(join(home, ".codex"), { recursive: true });

    if (conflict === "file") {
      writeFileSync(target, "unmanaged rules\n");
    } else {
      symlinkSync("../missing/AGENTS.md", target);
    }

    const failures: Array<SyncFailure> = [];
    syncCodexRules(runtime, [{ name: "extra", marketplaceId: "extra-market" }], failures);

    assert.deepEqual(failures, []);
    assert.equal(lstatSync(target).isFile(), conflict === "file");

    if (conflict === "file") {
      assert.equal(readFileSync(target, "utf8"), "unmanaged rules\n");
    }
  }
});

test("removes the rules file when no selected Codex plugin ships rules", () => {
  const { runtime, target } = fixture([extra]);
  const failures: Array<SyncFailure> = [];
  syncCodexRules(runtime, [{ name: "extra", marketplaceId: "extra-market" }], failures);

  syncCodexRules(runtime, [], failures);

  assert.deepEqual(failures, []);
  assert.equal(existsSync(target), false);
});

test("a profile switch keeps local edits to generated rules", () => {
  const { runtime, target } = fixture([extra]);
  const failures: Array<SyncFailure> = [];
  const messages: Array<string> = [];
  runtime.stderr.write = (message) => messages.push(message);
  syncCodexRules(runtime, [{ name: "extra", marketplaceId: "extra-market" }], failures);
  writeFileSync(target, "local edit\n");
  syncCodexRules(runtime, [], failures);
  assert.deepEqual(failures, []);
  assert.equal(readFileSync(target, "utf8"), "local edit\n");
  assert.match(messages.join(""), /Kept modified/);
});

test("leaves the rules file alone without the Codex CLI", () => {
  const { home, runtime, target } = fixture([extra], false);
  mkdirSync(join(home, ".codex"), { recursive: true });
  writeFileSync(target, "kept\n");
  const failures: Array<SyncFailure> = [];

  syncCodexRules(runtime, [], failures);

  assert.deepEqual(failures, []);
  assert.equal(readFileSync(target, "utf8"), "kept\n");
});

test("reports a rule with unterminated frontmatter", () => {
  const { runtime } = fixture([{ ...extra, rules: { "broken.md": "---\nkey: value\n## Rule\n" } }]);
  const failures: Array<SyncFailure> = [];

  syncCodexRules(runtime, [{ name: "extra", marketplaceId: "extra-market" }], failures);

  assert.match(failures[0]?.diagnostic ?? "", /unterminated frontmatter/);
});

test("keeps the rules file when a selected plugin is missing from Codex", () => {
  const { home, runtime, target } = fixture([extra]);
  mkdirSync(join(home, ".codex"), { recursive: true });
  writeFileSync(target, "## Previous\n", { mode: 0o600 });
  const failures: Array<SyncFailure> = [];

  syncCodexRules(
    runtime,
    [
      { name: "extra", marketplaceId: "extra-market" },
      { name: "kit", marketplaceId: "kit-market" },
    ],
    failures,
  );

  assert.deepEqual(failures, []);
  assert.equal(readFileSync(target, "utf8"), "## Previous\n");
});

test("restores owner-only mode on an unchanged rules file", () => {
  const { runtime, target } = fixture([extra]);
  const failures: Array<SyncFailure> = [];
  syncCodexRules(runtime, [{ name: "extra", marketplaceId: "extra-market" }], failures);
  chmodSync(target, 0o644);

  syncCodexRules(runtime, [{ name: "extra", marketplaceId: "extra-market" }], failures);

  assert.deepEqual(failures, []);
  assert.equal(lstatSync(target).mode & 0o777, 0o600);
});

test("rejects a plugin version that escapes the plugin cache", () => {
  const { runtime, target } = fixture([{ ...extra, version: "../../.." }]);
  const failures: Array<SyncFailure> = [];

  syncCodexRules(runtime, [{ name: "extra", marketplaceId: "extra-market" }], failures);

  assert.match(failures[0]?.diagnostic ?? "", /escapes/);
  assert.equal(existsSync(target), false);
});
