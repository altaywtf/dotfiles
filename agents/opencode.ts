import { createHash } from "node:crypto";
import { existsSync, lstatSync, readdirSync, readFileSync, statSync } from "node:fs";
import { userInfo } from "node:os";
import { dirname, isAbsolute, join } from "node:path";
import { Schema } from "effect";
import parseFrontmatter from "front-matter";
import { isInside } from "../lib/paths.ts";
import { writeFileAtomic } from "../lib/atomic-write.ts";
import { decodeOr, decodeOrThrow, readJsonFile } from "./decode.ts";
import { isDevboxProfile, isPersonalProfile, isWorkstationProfile, SafeName } from "./harness.ts";
import { checkLocalFile } from "./local.ts";
import { personalMcps } from "./mcps/catalog.ts";
import { ownedRule, pluginRules } from "./plugin-rules.ts";
import type { Plugin } from "./plugins/entries.ts";
import { marketplacePluginRoot, readMarketplaces } from "./rule-links.ts";
import { writeLine, type Runtime } from "./runtime.ts";

const SkillFields = Schema.Struct({
  name: Schema.String,
  description: Schema.String,
  "disable-model-invocation": Schema.optionalKey(Schema.Boolean),
});

const SkillResponse = Schema.fromJsonString(
  Schema.Struct({
    data: Schema.Array(
      Schema.Struct({
        name: Schema.String,
        path: Schema.String,
        description: Schema.String,
        content: Schema.String,
        autoinvoke: Schema.optionalKey(Schema.Boolean),
      }),
    ),
  }),
);

export function staleSkills(directories: ReadonlyArray<string>, response: string) {
  const { data } = Schema.decodeSync(SkillResponse)(response);
  const entries = new Map(data.map((skill) => [skill.path, skill]));
  const stale = new Set<string>();

  for (const directory of directories) {
    for (const file of readdirSync(directory, { withFileTypes: true })) {
      if (!file.isDirectory()) {
        continue;
      }

      const path = join(directory, file.name, "SKILL.md");

      if (!existsSync(path)) {
        continue;
      }

      const { attributes, body } = parseFrontmatter(readFileSync(path, "utf8"));
      const expected = Schema.decodeUnknownSync(SkillFields)(attributes);
      const actual = entries.get(path);

      if (
        !actual ||
        actual.name !== expected.name ||
        actual.description !== expected.description ||
        actual.content.trim() !== body.trim() ||
        (actual.autoinvoke ?? true) !== !expected["disable-model-invocation"]
      ) {
        stale.add(path);
      }

      entries.delete(path);
    }

    for (const path of entries.keys()) {
      if (isInside(directory, path)) {
        stale.add(path);
      }
    }
  }

  return stale.size;
}

const Remote = Schema.Struct({
  type: Schema.Literals(["http", "streamable-http"]),
  url: Schema.String.check(
    Schema.makeFilter((url) => URL.canParse(url) && new URL(url).protocol === "https:"),
  ),
});

const PluginMcps = Schema.Struct({ mcpServers: Schema.Record(SafeName, Remote) });

const LocalSettings = Schema.Struct({
  claudeConfigDirs: Schema.NonEmptyArray(
    Schema.String.check(Schema.isPattern(/^~\/\.claude(?:-[a-zA-Z0-9_-]+)?$/)),
  ),
});

export function openCodeCommand(runtime: Runtime): string | undefined {
  const desktopCli = "/Applications/OpenCode.app/Contents/Resources/opencode-cli";

  if (existsSync(desktopCli) && runtime.env.HOME === userInfo().homedir) {
    return desktopCli;
  }

  return runtime.commandExists("opencode") ? "opencode" : undefined;
}

function personalProviders(home: string) {
  const path = join(home, ".config/dotfiles/opencode.json");
  const file = lstatSync(path, { throwIfNoEntry: false });

  if (!file) {
    return undefined;
  }

  checkLocalFile(path, file.isSymbolicLink() ? statSync(path) : file);

  const { claudeConfigDirs } = decodeOrThrow(
    LocalSettings,
    readJsonFile(path, path),
    (detail) => `${path}: invalid claudeConfigDirs: ${detail}`,
  );

  return { "claude-agent": { settings: { configDir: claudeConfigDirs } } };
}

function generated(json: string): string {
  const digest = createHash("sha256").update(json).digest("hex");

  return `// dotfiles agents:sync ${digest}\n${json}`;
}

function current(path: string): string | undefined {
  const info = lstatSync(path, { throwIfNoEntry: false });

  if (!info) {
    return undefined;
  }

  if (!info.isFile()) {
    throw new Error(`Expected a regular file at ${path}`);
  }

  return readFileSync(path, "utf8");
}

const ServiceSettings = Schema.fromJsonString(
  Schema.StructWithRest(
    Schema.Struct({ env: Schema.optionalKey(Schema.Record(Schema.String, Schema.String)) }),
    [Schema.Record(Schema.String, Schema.Json)],
  ),
);

function syncServiceEnv(
  runtime: Runtime,
  path: string,
  managed: Readonly<Record<string, string>>,
  checkOnly: boolean,
): void {
  const before = current(path);

  const settings = decodeOr(
    ServiceSettings,
    before ?? "{}",
    `Invalid OpenCode service configuration at ${path}`,
  );

  if (Object.entries(managed).every(([key, value]) => settings.env?.[key] === value)) {
    return;
  }

  if (checkOnly) {
    throw new Error(`OpenCode service configuration drift: ${path}; run mise run agents:sync`);
  }

  const env = { ...settings.env, ...managed };

  if (current(path) !== before) {
    throw new Error(`OpenCode service settings changed during sync: ${path}`);
  }

  writeFileAtomic(path, `${JSON.stringify({ ...settings, env }, null, 2)}\n`);
  writeLine(runtime.stdout, "OpenCode: restart the service when idle to apply its settings");
}

function ownedRules(target: string, existing: string) {
  const json = existing.slice(existing.indexOf("\n") + 1);

  if (generated(json) !== existing) {
    throw new Error(`Refusing to replace unmanaged edits at ${target}`);
  }

  const schema = Schema.fromJsonString(
    Schema.Struct({ instructions: Schema.Array(Schema.String) }),
  );

  return decodeOrThrow(schema, json, () => `Invalid generated configuration at ${target}`)
    .instructions;
}

export function syncOpenCode(
  runtime: Runtime,
  profile: string,
  plugins: ReadonlyArray<Plugin>,
  mode: "sync" | "check" | "adopt" = "sync",
) {
  const home = runtime.env.HOME;

  if (!home || !isAbsolute(home)) {
    throw new Error("OpenCode requires an absolute HOME");
  }

  const config = join(runtime.env.XDG_CONFIG_HOME || join(home, ".config"), "opencode");
  const target = join(config, "opencode.jsonc");
  const existing = current(target);
  const rulesRoot = join(config, "dotfiles-rules");

  if (lstatSync(rulesRoot, { throwIfNoEntry: false })?.isSymbolicLink()) {
    throw new Error(`Refusing to follow symlink at ${rulesRoot}`);
  }

  const previous = existing === undefined ? [] : ownedRules(target, existing);

  const marketplaces = readMarketplaces(home);
  const rules = new Map<string, string>();
  const skills: Array<string> = [];

  const servers = new Map<
    string,
    { type: "remote"; url: string } | { type: "local"; command: ReadonlyArray<string> }
  >();

  for (const { name, command } of personalMcps(profile, home)) {
    servers.set(name, { type: "local", command });
  }

  for (const plugin of plugins) {
    if (!plugin.harnesses.includes("opencode")) {
      continue;
    }

    const source = marketplaces[plugin.marketplaceId]?.installLocation;
    const root = source && marketplacePluginRoot(source, plugin);

    if (!root || !existsSync(root)) {
      throw new Error(
        `OpenCode: missing marketplace checkout for ${plugin.name}@${plugin.marketplaceId}`,
      );
    }

    const dir = join(root, "skills");

    if (existsSync(dir)) {
      skills.push(dir);
    }

    for (const { name, body } of pluginRules(join(root, "rules"))) {
      const file = join(rulesRoot, `${plugin.name}@${plugin.marketplaceId}-${name}`);
      rules.set(file, `${body}\n`);
    }

    const path = join(root, ".mcp.json");

    if (existsSync(path)) {
      const { mcpServers } = decodeOrThrow(
        PluginMcps,
        readJsonFile(path, path),
        () => `Unsupported OpenCode MCP at ${path}`,
      );

      for (const [name, server] of Object.entries(mcpServers)) {
        if (servers.has(name)) {
          throw new Error(`Duplicate OpenCode MCP: ${name}`);
        }

        servers.set(name, { type: "remote", url: server.url });
      }
    }
  }

  const browse = join(home, ".local/bin/browse");
  const configured = Object.fromEntries(servers);

  if (isWorkstationProfile(profile) && existsSync(browse)) {
    if (servers.has("browse")) {
      throw new Error("Duplicate OpenCode MCP: browse");
    }

    Object.assign(configured, {
      browse: {
        type: "local",
        command: [browse, "mcp"],
        cwd: home,
        pool: true,
        environment: { OPENCODE_BROWSER_RUNTIME: "auto-update" },
      },
    });
  }

  const settings = {
    $schema: "https://opencode.ai/config.json",
    providers: isPersonalProfile(profile) ? personalProviders(home) : undefined,
    compaction: { buffer: 600_000 },
    instructions: [...rules.keys()],
    skills,
    mcp: { servers: configured },
  };

  if (mode === "adopt") {
    for (const [path, content] of rules) {
      if (previous.includes(path) && current(path) === content) {
        ownedRule(runtime, path).remember(content);
      }
    }

    return settings;
  }

  const checkOnly = mode === "check";

  const serviceEnv = {
    OPENCODE_DISABLE_CLAUDE_CODE_SKILLS: "1",
    ...(isDevboxProfile(profile) && {
      OPENCODE_CLAUDE_PATH: join(home, ".local/share/mise/shims/claude"),
    }),
  };

  syncServiceEnv(runtime, join(config, "service.json"), serviceEnv, checkOnly);

  const desired = generated(`${JSON.stringify(settings, null, 2)}\n`);

  for (const [path, content] of rules) {
    const before = current(path);
    const rule = ownedRule(runtime, path);

    if (before === content) {
      if (!checkOnly) {
        rule.remember(content);
      }

      continue;
    }

    if (checkOnly) {
      throw new Error(`OpenCode configuration drift: ${path}; run mise run agents:sync`);
    }

    if (before !== undefined && !previous.includes(path)) {
      throw new Error(`Refusing to replace unmanaged rule at ${path}`);
    }

    if (before !== undefined && !rule.canChange(before)) {
      continue;
    }

    writeFileAtomic(path, content);
    rule.remember(content);
  }

  for (const path of previous) {
    if (!checkOnly && dirname(path) === rulesRoot && !rules.has(path)) {
      const rule = ownedRule(runtime, path);
      const before = current(path);

      if (before !== undefined && rule.canChange(before)) {
        rule.remove();
      }
    }
  }

  if (existing !== desired) {
    if (checkOnly) {
      throw new Error(`OpenCode configuration drift: ${target}; run mise run agents:sync`);
    }

    if (current(target) !== existing) {
      throw new Error(`OpenCode configuration changed during sync: ${target}`);
    }

    writeFileAtomic(target, desired);
  }

  if (!checkOnly) {
    writeLine(
      runtime.stdout,
      `OpenCode: ${rules.size} rules, ${skills.length} skill sources, ${Object.keys(configured).length} MCP servers`,
    );
  }

  return settings;
}
