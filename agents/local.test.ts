import assert from "node:assert/strict";
import { chmodSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "vite-plus/test";

import { readLocalOverlay } from "./local.ts";
import { agentDirectories } from "./runtime-fixture.ts";

test("rejects malformed JSON, non-objects, and unsupported keys", () => {
  const { repoDir: root } = agentDirectories();
  const path = join(root, "agents/local.json");
  writeFileSync(path, "{", { mode: 0o600 });
  assert.throws(() => readLocalOverlay(root), /Invalid local agent overlay at .*JSON/);
  writeFileSync(path, "[]", { mode: 0o600 });
  assert.throws(() => readLocalOverlay(root), /expected an object/);
  writeFileSync(path, '{"agents":[]}', { mode: 0o600 });
  assert.throws(() => readLocalOverlay(root), /unsupported keys agents; expected mcps, plugins/);
});

test("rejects a symlink and a group or world writable file", () => {
  const { repoDir: root } = agentDirectories();
  const path = join(root, "agents/local.json");
  writeFileSync(join(root, "elsewhere.json"), "{}", { mode: 0o600 });
  symlinkSync(join(root, "elsewhere.json"), path);
  assert.throws(() => readLocalOverlay(root), /must be a regular file/);
  rmSync(path);
  writeFileSync(path, "{}", { mode: 0o600 });

  for (const mode of [0o620, 0o602]) {
    chmodSync(path, mode);
    assert.throws(() => readLocalOverlay(root), /must not be group or world writable/);
  }
});
