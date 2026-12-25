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
import { ownedRule } from "./plugin-rules.ts";
import type { Plugin } from "./plugins/entries.ts";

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
  writeFileSync(join(root, "rules/a.md"), "---\n\nFirst\n\n---\n\nSecond");
  const browse = join(home, ".local/bin/browse");
  mkdirSync(join(home, ".local/bin"), { recursive: true });
  writeFileSync(browse, "", { mode: 0o755 });
  mkdirSync(join(home, ".paper/bin"), { recursive: true });
  writeFileSync(join(home, ".paper/bin/paper"), "");
  syncOpenCode(runtime, "workstation personal", [plugin]);

  const original = readFileSync(config, "utf8");
  const settings = JSON.parse(original.slice(original.indexOf("\n") + 1));
  assert.deepEqual(settings.instructions, [join(root, "rules/*.md")]);
  assert.deepEqual(settings.skills, [join(root, "skills")]);
  assert.deepEqual(settings.mcp.servers.remote, { type: "remote", url: "https://example.org/mcp" });
  assert.deepEqual(settings.mcp.servers.paper, {
    type: "local",
    command: [join(home, ".paper/bin/paper"), "mcp"],
  });
  assert.deepEqual(settings.mcp.servers.browse.command, [browse, "mcp"]);

  syncOpenCode(runtime, "devbox personal", [plugin]);
  const devbox = readFileSync(config, "utf8");
  assert.match(devbox, /"paper"/);
  assert.doesNotMatch(devbox, /"browse"/);
  syncOpenCode(runtime, "workstation", [plugin]);
  const workstation = readFileSync(config, "utf8");
  assert.deepEqual(
    JSON.parse(workstation.slice(workstation.indexOf("\n") + 1)).mcp.servers.browse.command,
    [browse, "mcp"],
  );
  syncOpenCode(runtime, "workstation personal", [plugin]);

  const other: Plugin = { ...plugin, harnesses: ["claude"] };
  assert.throws(() => syncOpenCode(runtime, "devbox", [other], "check"), /drift/);
  assert.equal(readFileSync(config, "utf8"), original);
  syncOpenCode(runtime, "devbox", [other]);
  assert.doesNotMatch(readFileSync(config, "utf8"), /paper|browse|example.org|fixture/);

  writeFileSync(config, "{}");
  assert.throws(() => syncOpenCode(runtime, "devbox", [other]), /unmanaged edits/);
  assert.equal(readFileSync(config, "utf8"), "{}");
});

test("personal profiles preserve the configured Claude login order across syncs", ({
  onTestFinished,
}) => {
  const home = mkdtempSync(join(tmpdir(), "opencode-accounts-"));
  onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const runtime = createRuntime({ HOME: home });
  const dir = join(home, ".config/dotfiles");
  mkdirSync(dir, { recursive: true });
  assert.equal(syncOpenCode(runtime, "workstation personal", []).providers, undefined);
  const path = join(home, "private.json");
  symlinkSync(path, join(dir, "opencode.json"));
  const claudeConfigDirs = ["~/.claude", "~/.claude-other"];
  writeFileSync(path, JSON.stringify({ claudeConfigDirs }));

  for (const profile of ["workstation personal", "devbox personal"]) {
    const settings = syncOpenCode(runtime, profile, []);
    assert.deepEqual(settings.providers, {
      "claude-agent": { settings: { configDir: claudeConfigDirs } },
    });
    syncOpenCode(runtime, profile, [], "check");
  }

  assert.equal(syncOpenCode(runtime, "devbox", []).providers, undefined);
  chmodSync(path, 0o620);
  assert.throws(() => syncOpenCode(runtime, "devbox personal", []), /group or world writable/);
  chmodSync(path, 0o600);
  writeFileSync(path, '{"claudeConfigDirs":[]}');
  assert.throws(() => syncOpenCode(runtime, "devbox personal", []), /claudeConfigDirs/);
});

test("OpenCode sync isolates Claude skills while preserving private service settings", ({
  onTestFinished,
}) => {
  const home = mkdtempSync(join(tmpdir(), "opencode-service-"));
  onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const runtime = createRuntime({ HOME: home, XDG_CONFIG_HOME: join(home, "config") });
  const service = join(home, "config/opencode/service.json");

  const sync = (checkOnly = false) =>
    syncOpenCode(runtime, "devbox personal", [], checkOnly ? "check" : "sync");

  sync();
  const flag = "OPENCODE_DISABLE_CLAUDE_CODE_SKILLS";
  const claude = { OPENCODE_CLAUDE_PATH: join(home, ".local/share/mise/shims/claude") };
  assert.deepEqual(JSON.parse(readFileSync(service, "utf8")), { env: { [flag]: "1", ...claude } });
  const existing = { port: 43_210, remote: false, env: { OTHER: "keep", [flag]: "0" } };
  const before = JSON.stringify(existing);
  writeFileSync(service, before);
  assert.throws(() => sync(true), /drift/);
  assert.equal(readFileSync(service, "utf8"), before);
  sync();
  assert.deepEqual(JSON.parse(readFileSync(service, "utf8")), {
    ...existing,
    env: { OTHER: "keep", [flag]: "1", ...claude },
  });
  sync(true);

  const stale = {
    env: { [flag]: "1", OPENCODE_CLAUDE_PATH: "/installs/claude-code/2.1.353/claude" },
  };

  writeFileSync(service, JSON.stringify(stale));
  assert.throws(() => sync(true), /drift/);
  sync();
  assert.deepEqual(JSON.parse(readFileSync(service, "utf8")), { env: { [flag]: "1", ...claude } });
  const workstation = { env: { [flag]: "1", OTHER: "keep" } };
  writeFileSync(service, JSON.stringify(workstation));
  syncOpenCode(runtime, "workstation personal", [], "check");
  syncOpenCode(runtime, "workstation personal", []);
  assert.deepEqual(JSON.parse(readFileSync(service, "utf8")), workstation);
  const invalid = '{"env":"private-value"}';
  writeFileSync(service, invalid);
  assert.throws(() => sync(), /Invalid OpenCode service/);
  assert.equal(readFileSync(service, "utf8"), invalid);
});

test("OpenCode sync removes its old rule copies and keeps edited ones", ({ onTestFinished }) => {
  const home = mkdtempSync(join(tmpdir(), "opencode-copies-"));
  onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const runtime = createRuntime({ HOME: home });
  const copies = join(home, ".config/opencode/dotfiles-rules");
  const [stale, edited] = ["kit@a-stale.md", "kit@a-edited.md"].map((name) => join(copies, name));
  mkdirSync(copies, { recursive: true });

  for (const path of [stale, edited]) {
    writeFileSync(path, "copy\n");
    ownedRule(runtime, path).remember("copy\n");
  }

  writeFileSync(edited, "mine\n");
  symlinkSync("missing", join(copies, "link.md"));
  mkdirSync(join(copies, "folder"));
  syncOpenCode(runtime, "devbox", []);
  assert.equal(existsSync(stale), false);
  assert.equal(readFileSync(edited, "utf8"), "mine\n");

  rmSync(edited);
  rmSync(join(copies, "link.md"));
  rmSync(join(copies, "folder"), { recursive: true });
  syncOpenCode(runtime, "devbox", []);
  assert.equal(existsSync(copies), false);
});
