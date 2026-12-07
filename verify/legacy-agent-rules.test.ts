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
  assertManagedLinks,
  cleanupFixtures,
  createFixture,
  runWrapper,
} from "./agent-fragments-fixture.ts";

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

test("removes rules rendered at the old home-root path", () => {
  const { home } = createFixture();
  writeFileSync(join(home, "AGENTS.md"), "previously rendered rules\n");

  runWrapper(home);

  assertManagedLinks(home);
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
