import assert from "node:assert/strict";
import { existsSync, mkdirSync, readFileSync, readlinkSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { afterEach, test } from "vite-plus/test";

import {
  assertManagedLinks,
  cleanupFixtures,
  createFixture,
  runWrapper,
  runWrapperResult,
} from "./agent-fragments-fixture.ts";

afterEach(cleanupFixtures);

function agentSourceFixture(home: string, files: Record<string, string>): string {
  const source = join(home, "agent-source");
  mkdirSync(source, { recursive: true });

  for (const [name, contents] of Object.entries(files)) {
    mkdirSync(dirname(join(source, name)), { recursive: true });
    writeFileSync(join(source, name), contents, { mode: 0o600 });
  }

  mkdirSync(join(home, ".config/dotfiles"), { recursive: true });
  writeFileSync(join(home, ".config/dotfiles/agent-source"), `${source}\n`, { mode: 0o600 });

  return source;
}

test("links the stored agent source before rendering what reads it", () => {
  const { home } = createFixture();

  const source = agentSourceFixture(home, {
    "settings/claude-automode.json": "{}\n",
    "settings/codex.rules": "",
    "settings/claude-settings.json": '{"model":"local-model","env":{"LOCAL":"1"}}\n',
  });

  runWrapper(home);

  const local = join(home, ".config/dotfiles");
  assert.equal(
    readlinkSync(join(local, "claude-automode.json")),
    join(source, "settings/claude-automode.json"),
  );
  assert.equal(readlinkSync(join(local, "codex.rules")), join(source, "settings/codex.rules"));
  assertManagedLinks(home);
  const settings = JSON.parse(readFileSync(join(home, ".claude/settings.json"), "utf8"));
  assert.deepEqual(settings.autoMode, {});
  assert.equal(settings.model, "local-model");
  assert.equal(settings.env.LOCAL, "1");
  assert.equal(settings.env.DISABLE_ERROR_REPORTING, "1");
});

test("drops an agent source link whose file is gone", () => {
  const { home } = createFixture();
  const source = agentSourceFixture(home, { "settings/codex.rules": "" });
  runWrapper(home);

  rmSync(join(source, "settings/codex.rules"));
  runWrapper(home);

  assert.equal(existsSync(join(home, ".config/dotfiles/codex.rules")), false);
});

test("refuses to replace a hand-written fragment with a agent source link", () => {
  const { home } = createFixture();
  agentSourceFixture(home, { "settings/codex.rules": "" });
  writeFileSync(join(home, ".config/dotfiles/codex.rules"), "", { mode: 0o600 });

  const result = runWrapperResult(home);

  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /codex\.rules is a regular file/);
});
