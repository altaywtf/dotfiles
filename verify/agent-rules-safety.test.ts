import assert from "node:assert/strict";
import { chmodSync, mkdirSync, readFileSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { afterEach, test } from "vite-plus/test";

import {
  cleanupFixtures,
  createFixture,
  runChezmoiResult,
  runWrapperResult,
} from "./agent-rules-fixture.ts";

afterEach(cleanupFixtures);

function linkReadableCheckout(name: string) {
  const { home, root } = createFixture();
  const target = join(root, "rules-checkout/templates", name);
  mkdirSync(dirname(target), { recursive: true });
  writeFileSync(target, "### Shared checkout fixture rule\n");
  chmodSync(target, 0o644);
  const privateRules = join(home, ".config/dotfiles", name);
  mkdirSync(dirname(privateRules), { recursive: true });
  symlinkSync(target, privateRules);

  return { home, target };
}

test("restricts linked local Markdown that a checkout update left group and other readable", () => {
  const { home, target } = linkReadableCheckout("agents.start.md");

  const result = runWrapperResult(home);

  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stderr, /restricted local agent rules to owner-only access/);
  assert.equal(statSync(target).mode & 0o777, 0o600);
  assert.match(
    readFileSync(join(home, ".agents/AGENTS.md"), "utf8"),
    /Shared checkout fixture rule/,
  );
});

test("a preview reports a readable local Markdown target without changing it", () => {
  const { home, target } = linkReadableCheckout("agents.start.md");

  const result = runWrapperResult(home, "workstation", ["--dry-run"]);

  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stderr, /would restrict local agent rules to owner-only access/);
  assert.equal(statSync(target).mode & 0o777, 0o644);
});

test("rejects local Markdown granting group or other write access", () => {
  for (const mode of [0o660, 0o602]) {
    const { home } = createFixture();
    const privateRules = join(home, ".config/dotfiles/agents.start.md");
    mkdirSync(dirname(privateRules), { recursive: true });
    writeFileSync(privateRules, "### Permissive fixture rule\n");
    chmodSync(privateRules, mode);

    const result = runWrapperResult(home);

    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /local agent rules must not grant group or other write access/);
  }
});

test("rejects a broken local Markdown link", () => {
  for (const profile of ["workstation", "personal-devbox"]) {
    const { home } = createFixture();
    const privateRules = join(home, ".config/dotfiles/agents.start.md");
    mkdirSync(dirname(privateRules), { recursive: true });
    symlinkSync(join(home, "missing-agents.start.md"), privateRules);

    const result = runWrapperResult(home, profile);

    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /local agent rules link is broken/);
  }
});

test("rejects local Markdown owned by another user", (context) => {
  if (process.getuid?.() === 0) {
    context.skip("requires a non-root test runner");

    return;
  }

  const { home } = createFixture();
  const privateRules = join(home, ".config/dotfiles/agents.start.md");
  mkdirSync(dirname(privateRules), { recursive: true });
  symlinkSync("/usr/bin/true", privateRules);

  const result = runWrapperResult(home);

  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /local agent rules must be owned by the current user/);
});

test("rejects a local Markdown symlink resolving to a directory", () => {
  const { config, home, root } = createFixture();
  const privateRules = join(home, ".config/dotfiles/agents.start.md");
  const directory = join(root, "private/rules");
  mkdirSync(dirname(privateRules), { recursive: true });
  mkdirSync(directory, { recursive: true });
  symlinkSync(directory, privateRules);

  const wrapperResult = runWrapperResult(home);
  const chezmoiResult = runChezmoiResult(home, config, "apply");

  assert.notEqual(wrapperResult.status, 0);
  assert.match(wrapperResult.stderr, /local agent rules must resolve to a regular file/);
  assert.notEqual(chezmoiResult.status, 0);
  assert.match(chezmoiResult.stderr, /agents\.start\.md must resolve to a regular file/);
});
