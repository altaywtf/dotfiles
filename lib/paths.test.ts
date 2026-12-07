import assert from "node:assert/strict";
import { test } from "vite-plus/test";

import { isInside } from "./paths.ts";

test("treats the root and its descendants as inside, including names that start with two dots", () => {
  assert.equal(isInside("/repo", "/repo"), true);
  assert.equal(isInside("/repo", "/repo/src/file.ts"), true);
  assert.equal(isInside("/repo", "/repo/..notes"), true);
  assert.equal(isInside("/repo", "/repo/..cache/x"), true);
});

test("treats parents, siblings, and other trees as outside", () => {
  assert.equal(isInside("/repo", "/"), false);
  assert.equal(isInside("/repo", "/repo-other/file"), false);
  assert.equal(isInside("/repo", "/repo/../etc/passwd"), false);
  assert.equal(isInside("/repo/a", "/repo/b"), false);
});
