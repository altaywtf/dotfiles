import assert from "node:assert/strict";
import { chmodSync, mkdirSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { afterEach, test } from "vite-plus/test";

import { cleanupFixtures, createFixture, runWrapperResult } from "./agent-fragments-fixture.ts";

afterEach(cleanupFixtures);

function linkReadableCheckout(name: string) {
  const { home, root } = createFixture();
  const target = join(root, "rules-checkout/templates", name);
  mkdirSync(dirname(target), { recursive: true });
  writeFileSync(target, "");
  chmodSync(target, 0o644);
  const fragment = join(home, ".config/dotfiles", name);
  mkdirSync(dirname(fragment), { recursive: true });
  symlinkSync(target, fragment);

  return { home, target };
}

test("restricts linked local fragment that a checkout update left group and other readable", () => {
  const { home, target } = linkReadableCheckout("claude-settings.json");

  const result = runWrapperResult(home);

  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stderr, /restricted local agent fragment to owner-only access/);
  assert.equal(statSync(target).mode & 0o777, 0o600);
});

test("a preview reports a readable local fragment target without changing it", () => {
  const { home, target } = linkReadableCheckout("claude-settings.json");

  const result = runWrapperResult(home, "base", ["--dry-run"]);

  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stderr, /would restrict local agent fragment to owner-only access/);
  assert.equal(statSync(target).mode & 0o777, 0o644);
});

test("rejects local fragment granting group or other write access", () => {
  for (const mode of [0o660, 0o602]) {
    const { home } = createFixture();
    const fragment = join(home, ".config/dotfiles/claude-settings.json");
    mkdirSync(dirname(fragment), { recursive: true });
    writeFileSync(fragment, "");
    chmodSync(fragment, mode);

    const result = runWrapperResult(home);

    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /local agent fragment must not grant group or other write access/);
  }
});

test("rejects a broken local fragment link", () => {
  for (const profile of ["base", "devbox personal"]) {
    const { home } = createFixture();
    const fragment = join(home, ".config/dotfiles/claude-settings.json");
    mkdirSync(dirname(fragment), { recursive: true });
    symlinkSync(join(home, "missing-settings"), fragment);

    const result = runWrapperResult(home, profile);

    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /local agent fragment link is broken/);
  }
});

test("rejects local fragment owned by another user", (context) => {
  if (process.getuid?.() === 0) {
    context.skip("requires a non-root test runner");

    return;
  }

  const { home } = createFixture();
  const fragment = join(home, ".config/dotfiles/claude-settings.json");
  mkdirSync(dirname(fragment), { recursive: true });
  symlinkSync("/usr/bin/true", fragment);

  const result = runWrapperResult(home);

  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /local agent fragment must be owned by the current user/);
});

test("rejects a local fragment symlink resolving to a directory", () => {
  const { home, root } = createFixture();
  const fragment = join(home, ".config/dotfiles/claude-settings.json");
  const directory = join(root, "private/rules");
  mkdirSync(dirname(fragment), { recursive: true });
  mkdirSync(directory, { recursive: true });
  symlinkSync(directory, fragment);

  const result = runWrapperResult(home);

  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /local agent fragment must resolve to a regular file/);
});
