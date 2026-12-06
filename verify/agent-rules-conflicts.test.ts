import assert from "node:assert/strict";
import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { afterEach, test } from "vite-plus/test";

import {
  assertManagedRules,
  cleanupFixtures,
  createFixture,
  runWrapper,
} from "./agent-rules-fixture.ts";

afterEach(cleanupFixtures);

function assertNoBackups(home: string): void {
  for (const directory of [
    home,
    join(home, ".agents"),
    join(home, ".claude"),
    join(home, ".codex"),
    join(home, ".gemini"),
    join(home, ".grok"),
  ]) {
    if (!existsSync(directory)) {
      continue;
    }

    assert.deepEqual(
      readdirSync(directory).filter((name) => name.includes(".backup.")),
      [],
      directory,
    );
  }
}

test.each([
  [
    "an unmanaged file",
    (home: string) => {
      mkdirSync(join(home, ".codex"), { recursive: true });
      writeFileSync(join(home, ".codex/AGENTS.md"), "unmanaged fixture rules\n");
    },
  ],
  [
    "a broken link",
    (home: string) => {
      mkdirSync(join(home, ".codex"), { recursive: true });
      symlinkSync("../missing/AGENTS.md", join(home, ".codex/AGENTS.md"));
    },
  ],
  [
    "links to external rules",
    (home: string, root: string) => {
      const externalRules = join(root, "external/rules.md");
      mkdirSync(dirname(externalRules), { recursive: true });
      mkdirSync(join(home, ".codex"), { recursive: true });
      writeFileSync(externalRules, "external fixture rules\n");
      symlinkSync(externalRules, join(home, ".codex/AGENTS.md"));
    },
  ],
])("replaces conflicting %s without backups", (_name, conflict) => {
  const { home, root } = createFixture();
  conflict(home, root);

  runWrapper(home);

  assertManagedRules(home);
  assertNoBackups(home);
});

test("does not replace managed rule paths again", () => {
  const { home } = createFixture();

  runWrapper(home);
  const output = runWrapper(home);

  assertManagedRules(home);
  assert.doesNotMatch(output, /removed conflicting generated agent rules/);
  assertNoBackups(home);
});

test("removes rules rendered at the old home-root path", () => {
  const { home } = createFixture();
  writeFileSync(join(home, "AGENTS.md"), "previously rendered rules\n");

  runWrapper(home);

  assertManagedRules(home);
  assert.equal(existsSync(join(home, "AGENTS.md")), false);
  assertNoBackups(home);
});

test("removes the retired rules links and keeps a Gemini file of your own", () => {
  const linked = createFixture();
  mkdirSync(join(linked.home, ".agents"), { recursive: true });
  writeFileSync(join(linked.home, ".agents/AGENTS.md"), "old composed fixture rules\n");

  for (const link of [".claude/CLAUDE.md", ".gemini/GEMINI.md", ".grok/AGENTS.md"]) {
    mkdirSync(dirname(join(linked.home, link)), { recursive: true });
    symlinkSync("../.agents/AGENTS.md", join(linked.home, link));
  }

  runWrapper(linked.home);

  for (const link of [
    ".agents/AGENTS.md",
    ".claude/CLAUDE.md",
    ".gemini/GEMINI.md",
    ".grok/AGENTS.md",
  ]) {
    assert.equal(existsSync(join(linked.home, link)), false);
  }

  assertNoBackups(linked.home);

  const owned = createFixture();
  mkdirSync(join(owned.home, ".gemini"), { recursive: true });
  writeFileSync(join(owned.home, ".gemini/GEMINI.md"), "own fixture rules\n");

  runWrapper(owned.home);

  assert.equal(readFileSync(join(owned.home, ".gemini/GEMINI.md"), "utf8"), "own fixture rules\n");
  assertNoBackups(owned.home);
});
