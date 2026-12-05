import assert from "node:assert/strict";
import {
  appendFileSync,
  chmodSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readlinkSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { hostname } from "node:os";
import { dirname, join } from "node:path";
import { afterEach, test } from "vite-plus/test";

import {
  agentRulesCache,
  assertManagedRules,
  cleanupFixtures,
  createFixture,
  runChezmoi,
  runChezmoiResult,
  runWrapper,
  runWrapperResult,
  sharedFixtureRules,
} from "./agent-rules-fixture.ts";

afterEach(cleanupFixtures);

test("applies public rules and links without private output", () => {
  const { config, home } = createFixture();

  runChezmoi(home, config, "apply");
  const rules = assertManagedRules(home);

  assert.match(rules, /^## General guidelines/);
  assert.doesNotMatch(rules, /private fixture rule/);
  assert.match(rules, /Fixture shared rule/);
  assert.match(rules, /### Delivery/);
  assert.match(rules, /Shared fixture delivery rule\.\n$/);
  assert.equal(runChezmoi(home, config, "diff"), "");
  runChezmoi(home, config, "apply");
  assert.equal(runChezmoi(home, config, "diff"), "");
});

test("composes optional private Markdown before the shared rules", () => {
  const { home } = createFixture();
  const privateStart = join(home, ".config/dotfiles/agents.start.md");
  mkdirSync(dirname(privateStart), { recursive: true });
  writeFileSync(privateStart, "# Private fixture context\n\nLoad this first.\n");
  chmodSync(privateStart, 0o600);

  runWrapper(home);
  const rules = assertManagedRules(home);

  assert.match(rules, /^# Private fixture context\n\nLoad this first\.\n\n## General guidelines/);
  assert.match(rules, /Shared fixture delivery rule\.\n$/);
});

test("drops frontmatter from the private Markdown", () => {
  const { home } = createFixture();
  const privateStart = join(home, ".config/dotfiles/agents.start.md");
  mkdirSync(dirname(privateStart), { recursive: true });
  writeFileSync(
    privateStart,
    "---\r\ntrigger: always_on\r\ndescription: Private fixture\r\n---\r\n\r\n# Private fixture context\r\n",
  );
  chmodSync(privateStart, 0o600);

  runWrapper(home);

  assert.match(assertManagedRules(home), /^# Private fixture context\n\n## General guidelines/);
});

test("ignores a leftover agents.end.md", () => {
  for (const kind of ["file", "broken link"] as const) {
    const { home } = createFixture();
    const privateEnd = join(home, ".config/dotfiles/agents.end.md");
    mkdirSync(dirname(privateEnd), { recursive: true });

    if (kind === "file") {
      writeFileSync(privateEnd, "## Private fixture end\n", { mode: 0o666 });
      chmodSync(privateEnd, 0o666);
    } else {
      symlinkSync(join(home, "missing-agents.end.md"), privateEnd);
    }

    runWrapper(home);

    assert.equal(assertManagedRules(home), sharedFixtureRules);
  }
});

test("reads machine-local Markdown through a symlink", () => {
  const { home, root } = createFixture();
  const privateStart = join(home, ".config/dotfiles/agents.start.md");
  const externalStart = join(root, "private/agents.start.md");
  mkdirSync(dirname(privateStart), { recursive: true });
  mkdirSync(dirname(externalStart), { recursive: true });
  writeFileSync(externalStart, "## Symlinked fixture rule\n");
  chmodSync(externalStart, 0o600);
  symlinkSync(externalStart, privateStart);

  runWrapper(home);

  assert.match(assertManagedRules(home), /^## Symlinked fixture rule\n/);
});

test("omits private layers for blank Markdown", () => {
  const { home } = createFixture();
  mkdirSync(join(home, ".config/dotfiles"), { recursive: true });
  writeFileSync(join(home, ".config/dotfiles/agents.start.md"), " \n\t\n", { mode: 0o600 });

  runWrapper(home);

  assert.equal(assertManagedRules(home), sharedFixtureRules);
});

test("shows rule changes in diff and waits for an explicit apply", () => {
  const { config, home } = createFixture();
  runChezmoi(home, config, "apply");
  const rulesPath = join(home, ".agents/AGENTS.md");
  const before = readFileSync(rulesPath, "utf8");

  appendFileSync(
    agentRulesCache(home),
    "\nFixture public rule changed: `{{ .chezmoi.homeDir }}`.\n",
  );

  assert.match(runChezmoi(home, config, "diff"), /Fixture public rule changed/);
  assert.equal(readFileSync(rulesPath, "utf8"), before);
  runChezmoi(home, config, "apply");
  assert.match(
    readFileSync(rulesPath, "utf8"),
    /Fixture public rule changed: `\{\{ \.chezmoi\.homeDir \}\}`/,
  );
  assert.equal(runChezmoi(home, config, "diff"), "");
});

test("requires fetched machine-local rules instead of a repository copy", () => {
  const { config, home } = createFixture();
  rmSync(agentRulesCache(home));

  const result = runChezmoiResult(home, config, "apply");

  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /agent-rules\.md/);
});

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

const host = hostname().split(".")[0];

test("links the stored agent source before rendering what reads it", () => {
  const { config, home } = createFixture();

  const source = agentSourceFixture(home, {
    "rules/altay.md": "## Source start rule\n",
    [`rules/altay.${host}.md`]: "## Source host rule\n",
    "settings/claude-automode.json": "{}\n",
    "settings/codex.rules": "",
    "settings/claude-settings.json": '{"model":"local-model","env":{"LOCAL":"1"}}\n',
  });

  runWrapper(home);

  const local = join(home, ".config/dotfiles");
  assert.equal(readlinkSync(join(local, "agents.start.md")), join(source, "rules/altay.md"));
  assert.equal(
    readlinkSync(join(local, "claude-automode.json")),
    join(source, "settings/claude-automode.json"),
  );
  assert.equal(readlinkSync(join(local, "codex.rules")), join(source, "settings/codex.rules"));
  const rules = assertManagedRules(home);
  assert.match(rules, /^## Source start rule\n/);
  assert.doesNotMatch(rules, /Source host rule/);
  const settings = JSON.parse(readFileSync(join(home, ".claude/settings.json"), "utf8"));
  assert.deepEqual(settings.autoMode, {});
  assert.equal(settings.model, "local-model");
  assert.equal(settings.env.LOCAL, "1");
  assert.equal(settings.env.DISABLE_ERROR_REPORTING, "1");
  assert.equal(runChezmoi(home, config, "diff"), "");
});

test("drops an agent source link whose file is gone", () => {
  const { home } = createFixture();
  const source = agentSourceFixture(home, { "rules/altay.md": "## Source start rule\n" });
  runWrapper(home);

  rmSync(join(source, "rules/altay.md"));
  runWrapper(home);

  assert.equal(existsSync(join(home, ".config/dotfiles/agents.start.md")), false);
  assert.match(assertManagedRules(home), /^## General guidelines/);
});

test("refuses to replace a hand-written fragment with a agent source link", () => {
  const { home } = createFixture();
  agentSourceFixture(home, { "rules/altay.md": "## Source start rule\n" });
  writeFileSync(join(home, ".config/dotfiles/agents.start.md"), "## Mine\n", { mode: 0o600 });

  const result = runWrapperResult(home);

  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /agents\.start\.md is a regular file/);
});
