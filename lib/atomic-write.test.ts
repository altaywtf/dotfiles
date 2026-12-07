import assert from "node:assert/strict";
import {
  lstatSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, test } from "vite-plus/test";

import { writeFileAtomic } from "./atomic-write.ts";

const roots: Array<string> = [];

afterEach(() => {
  for (const root of roots.splice(0)) {
    rmSync(root, { force: true, recursive: true });
  }
});

function root(): string {
  const directory = mkdtempSync(join(tmpdir(), "atomic-write."));
  roots.push(directory);

  return directory;
}

test("writes the requested mode regardless of umask and leaves no temp files", () => {
  const directory = root();
  const target = join(directory, "nested/state.json");
  const umask = process.umask(0o000);

  try {
    writeFileAtomic(target, "one\n", 0o600);
  } finally {
    process.umask(umask);
  }

  assert.equal(readFileSync(target, "utf8"), "one\n");
  assert.equal(lstatSync(target).mode & 0o777, 0o600);
  assert.deepEqual(readdirSync(join(directory, "nested")), ["state.json"]);
});

test("replaces a symlink at the target with a regular file", () => {
  const directory = root();
  const outside = join(directory, "outside.txt");
  const target = join(directory, "target.txt");
  writeFileSync(outside, "keep\n");
  symlinkSync(outside, target);

  writeFileAtomic(target, "new\n");

  assert.equal(lstatSync(target).isFile(), true);
  assert.equal(readFileSync(target, "utf8"), "new\n");
  assert.equal(readFileSync(outside, "utf8"), "keep\n");
});
