import assert from "node:assert/strict";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "vite-plus/test";
import { createRuntime } from "./runtime.ts";
import { syncOpenCode } from "./opencode.ts";
import type { Plugin } from "./plugins.ts";

test("OpenCode follows profile changes, protects hand edits and keeps the last complete config on failure", ({
  onTestFinished,
}) => {
  const home = mkdtempSync(join(tmpdir(), "opencode-profile-"));
  onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const runtime = createRuntime({ HOME: home });
  const plugins = join(home, ".claude/plugins");
  const root = join(plugins, "marketplaces/fixture");
  const config = join(home, ".config/opencode/opencode.jsonc");

  const plugin: Plugin = {
    name: "kit",
    marketplace: "fixture/kit",
    marketplaceId: "fixture",
    harnesses: ["claude", "opencode"],
  };

  for (const dir of [".claude-plugin", "skills/demo", "rules"]) {
    mkdirSync(join(root, dir), { recursive: true });
  }

  writeFileSync(
    join(plugins, "known_marketplaces.json"),
    JSON.stringify({ fixture: { installLocation: root } }),
  );
  writeFileSync(
    join(root, ".claude-plugin/marketplace.json"),
    JSON.stringify({ plugins: [{ name: "kit", source: "./" }] }),
  );
  writeFileSync(
    join(root, ".mcp.json"),
    JSON.stringify({ mcpServers: { remote: { type: "http", url: "https://example.org/mcp" } } }),
  );
  writeFileSync(join(root, "rules/z.md"), "Last");
  writeFileSync(join(root, "rules/a.md"), "---\ntrigger: always_on\n---\nFirst");
  const browse = join(home, ".local/bin/browse");
  mkdirSync(join(home, ".local/bin"), { recursive: true });
  writeFileSync(browse, "", { mode: 0o755 });
  syncOpenCode(runtime, "personal-workstation", [plugin]);

  const original = readFileSync(config, "utf8");
  const settings = JSON.parse(original.slice(original.indexOf("\n") + 1));
  const paths: Array<string> = settings.instructions;

  assert.deepEqual(
    paths.map((path) => readFileSync(path, "utf8")),
    ["First\n", "Last\n"],
  );
  assert.deepEqual(settings.skills, [join(root, "skills")]);
  assert.deepEqual(settings.mcp.servers.remote, { type: "remote", url: "https://example.org/mcp" });
  assert.deepEqual(settings.mcp.servers.paper, {
    type: "local",
    command: [join(home, ".paper/bin/paper"), "mcp"],
  });
  assert.deepEqual(settings.mcp.servers.browse.command, [browse, "mcp"]);

  syncOpenCode(runtime, "personal-devbox", [plugin]);
  const devbox = readFileSync(config, "utf8");
  assert.match(devbox, /"paper"/);
  assert.doesNotMatch(devbox, /"browse"/);
  syncOpenCode(runtime, "personal-workstation", [plugin]);

  writeFileSync(join(root, "rules/z.md"), "---\ninvalid");
  assert.throws(
    () => syncOpenCode(runtime, "personal-devbox", [plugin]),
    /unterminated frontmatter/,
  );
  assert.equal(readFileSync(config, "utf8"), original);

  const other: Plugin = { ...plugin, harnesses: ["claude"] };
  assert.throws(() => syncOpenCode(runtime, "devbox", [other], true), /drift/);
  syncOpenCode(runtime, "devbox", [other]);
  assert.doesNotMatch(readFileSync(config, "utf8"), /paper|browse|example.org|fixture/);
  assert.ok(paths.every((path) => !existsSync(path)));

  writeFileSync(config, "{}");
  assert.throws(() => syncOpenCode(runtime, "devbox", [other]), /unmanaged edits/);
  assert.equal(readFileSync(config, "utf8"), "{}");
});

test("personal profiles discover OpenRouter models and preserve Claude login order", ({
  onTestFinished,
}) => {
  const home = mkdtempSync(join(tmpdir(), "opencode-accounts-"));
  onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const runtime = createRuntime({ HOME: home });
  const dir = join(home, ".config/dotfiles");
  mkdirSync(dir, { recursive: true });
  const openrouter = { discovery: { format: "openrouter", path: "/api/v1/models/user" } };
  assert.deepEqual(syncOpenCode(runtime, "personal-workstation", []).providers, { openrouter });
  const path = join(home, "private.json");
  symlinkSync(path, join(dir, "opencode.json"));
  const claudeConfigDirs = ["~/.claude", "~/.claude-other"];
  writeFileSync(path, JSON.stringify({ claudeConfigDirs }));

  for (const profile of ["personal-workstation", "personal-devbox"]) {
    const settings = syncOpenCode(runtime, profile, []);
    assert.deepEqual(settings.providers, {
      openrouter,
      "claude-agent": { settings: { configDir: claudeConfigDirs } },
    });
    syncOpenCode(runtime, profile, [], true);
  }

  assert.equal(syncOpenCode(runtime, "devbox", []).providers, undefined);
  chmodSync(path, 0o620);
  assert.throws(() => syncOpenCode(runtime, "personal-devbox", []), /group or world writable/);
  chmodSync(path, 0o600);
  writeFileSync(path, '{"claudeConfigDirs":[]}');
  assert.throws(() => syncOpenCode(runtime, "personal-devbox", []), /claudeConfigDirs/);
});

test("OpenCode sync isolates Claude skills while preserving private service settings", ({
  onTestFinished,
}) => {
  const home = mkdtempSync(join(tmpdir(), "opencode-service-"));
  onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const runtime = createRuntime({ HOME: home, XDG_CONFIG_HOME: join(home, "config") });
  const service = join(home, "config/opencode/service.json");
  const sync = (checkOnly = false) => syncOpenCode(runtime, "personal-devbox", [], checkOnly);
  sync();
  const flag = "OPENCODE_DISABLE_CLAUDE_CODE_SKILLS";
  assert.deepEqual(JSON.parse(readFileSync(service, "utf8")), { env: { [flag]: "1" } });
  const existing = { port: 43_210, remote: false, env: { OTHER: "keep", [flag]: "0" } };
  const before = JSON.stringify(existing);
  writeFileSync(service, before);
  assert.throws(() => sync(true), /drift/);
  assert.equal(readFileSync(service, "utf8"), before);
  sync();
  assert.deepEqual(JSON.parse(readFileSync(service, "utf8")), {
    ...existing,
    env: { OTHER: "keep", [flag]: "1" },
  });
  sync(true);
  const invalid = '{"env":"private-value"}';
  writeFileSync(service, invalid);
  assert.throws(() => sync(), /Invalid OpenCode service/);
  assert.equal(readFileSync(service, "utf8"), invalid);
});
