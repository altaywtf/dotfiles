import {
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readlinkSync,
  rmSync,
  symlinkSync,
} from "node:fs";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { Schema } from "effect";

import { decodeOrThrow, readJsonFile } from "./decode.ts";
import type { SyncFailure } from "./harness.ts";
import { writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";
import { errorMessage, sanitizeDiagnostic } from "../lib/diagnostics.ts";
import { isInside } from "../lib/paths.ts";

const KnownMarketplaces = Schema.Record(
  Schema.String,
  Schema.Struct({ installLocation: Schema.String }),
);

const MarketplaceCatalog = Schema.Struct({
  plugins: Schema.Array(Schema.Struct({ name: Schema.String, source: Schema.Unknown })),
});

type RulePlugin = { readonly name: string; readonly marketplaceId: string };

type RuleLink = { readonly path: string; readonly target: string };

function pluginRulesDir(installLocation: string, plugin: RulePlugin): string | undefined {
  const catalogPath = join(installLocation, ".claude-plugin/marketplace.json");

  if (!existsSync(catalogPath)) {
    return undefined;
  }

  const catalog = decodeOrThrow(
    MarketplaceCatalog,
    readJsonFile(catalogPath, catalogPath),
    (detail) => `${catalogPath}: ${detail}`,
  );

  const entry = catalog.plugins.find((candidate) => candidate.name === plugin.name);

  if (entry === undefined) {
    throw new Error(`${catalogPath} does not list ${plugin.name}`);
  }

  if (typeof entry.source !== "string") {
    throw new Error(`${catalogPath}: ${plugin.name} has no local source path`);
  }

  const root = resolve(installLocation, entry.source);

  if (!isInside(installLocation, root)) {
    throw new Error(`${catalogPath}: ${plugin.name} source escapes the marketplace`);
  }

  return join(root, "rules");
}

function currentLink(path: string): string | undefined {
  try {
    return lstatSync(path).isSymbolicLink() ? readlinkSync(path) : undefined;
  } catch {
    return undefined;
  }
}

function linkRules(
  rulesHome: string,
  plugin: { readonly name: string },
  rulesDir: string | undefined,
): Array<RuleLink> {
  if (rulesDir === undefined || !existsSync(rulesDir)) {
    return [];
  }

  return readdirSync(rulesDir, { withFileTypes: true })
    .filter((entry) => entry.isFile() && entry.name.endsWith(".md"))
    .map((entry) => entry.name)
    .sort()
    .map((name) => ({
      path: join(rulesHome, `${plugin.name}-${name}`),
      target: join(rulesDir, name),
    }));
}

function applyLinks(
  runtime: Runtime,
  label: string,
  rulesHome: string,
  owned: (target: string) => boolean,
  links: ReadonlyArray<RuleLink>,
  prune = true,
): void {
  const wanted = new Map(links.map((link) => [link.path, link.target]));

  mkdirSync(rulesHome, { recursive: true, mode: 0o700 });

  for (const name of prune ? readdirSync(rulesHome) : []) {
    const path = join(rulesHome, name);
    const target = currentLink(path);

    if (target !== undefined && owned(resolve(rulesHome, target)) && !wanted.has(path)) {
      rmSync(path, { force: true });
      writeLine(runtime.stdout, `${label}: removed rule link ${path}`);
    }
  }

  for (const link of links) {
    const target = currentLink(link.path);

    if (target === link.target) {
      continue;
    }

    if (target === undefined && existsSync(link.path)) {
      throw new Error(`${link.path} is not a link; move it to keep it`);
    }

    if (target !== undefined && !owned(resolve(dirname(link.path), target))) {
      throw new Error(`${link.path} links to ${target}; remove it to link ${link.target}`);
    }

    rmSync(link.path, { force: true });
    mkdirSync(dirname(link.path), { recursive: true });
    symlinkSync(link.target, link.path);
    writeLine(runtime.stdout, `${label}: linked rule ${link.path} -> ${link.target}`);
  }
}

export function syncClaudeRules(
  runtime: Runtime,
  plugins: ReadonlyArray<RulePlugin>,
  failures: Array<SyncFailure>,
): void {
  const label = "Claude Code";
  const home = runtime.env.HOME;

  if (home === undefined) {
    failures.push({ summary: `${label} rules: HOME is not set`, diagnostic: "" });

    return;
  }

  const rulesHome = join(home, ".claude/rules");
  const marketplacesRoot = join(home, ".claude/plugins/marketplaces");

  try {
    const knownPath = join(home, ".claude/plugins/known_marketplaces.json");

    const marketplaces = existsSync(knownPath)
      ? decodeOrThrow(
          KnownMarketplaces,
          readJsonFile(knownPath, knownPath),
          (detail) => `${knownPath}: ${detail}`,
        )
      : {};

    const roots = [
      marketplacesRoot,
      ...Object.values(marketplaces).map((entry) => entry.installLocation),
    ];

    const links = plugins.flatMap((plugin) => {
      const marketplace = marketplaces[plugin.marketplaceId];

      return linkRules(
        rulesHome,
        plugin,
        marketplace === undefined ? undefined : pluginRulesDir(marketplace.installLocation, plugin),
      );
    });

    applyLinks(
      runtime,
      label,
      rulesHome,
      (target) => roots.some((root) => isInside(root, target)),
      links,
    );
  } catch (error) {
    failures.push({ summary: `${label} rules`, diagnostic: errorMessage(error) });
  }
}

const GrokPluginList = Schema.Array(Schema.Struct({ name: Schema.String, path: Schema.String }));

export function syncGrokRules(
  runtime: Runtime,
  plugins: ReadonlyArray<{ readonly name: string }>,
  failures: Array<SyncFailure>,
): void {
  const label = "Grok Build CLI";

  if (!runtime.commandExists("grok")) {
    return;
  }

  const home = runtime.env.HOME;

  if (home === undefined) {
    failures.push({ summary: `${label} rules: HOME is not set`, diagnostic: "" });

    return;
  }

  const grokHome = resolve(runtime.env.GROK_HOME || join(home, ".grok"));
  const rulesHome = join(grokHome, "rules");
  const pluginsRoot = join(grokHome, "installed-plugins");

  try {
    const listArgs = ["plugin", "list", "--json"];
    const listed = runtime.run("grok", listArgs, { stdout: "capture", stderr: "capture" });

    if (listed.status !== 0) {
      failures.push({
        summary: `${label} rules: grok ${listArgs.join(" ")} (exit ${listed.status})`,
        diagnostic: sanitizeDiagnostic(`${listed.stdout}\n${listed.stderr}`),
      });

      return;
    }

    const paths = new Map(
      decodeOrThrow(
        Schema.fromJsonString(GrokPluginList),
        listed.stdout,
        (detail) => `unexpected plugin list: ${detail}`,
      )
        .filter((plugin) => isAbsolute(plugin.path))
        .map((plugin) => [plugin.name, plugin.path]),
    );

    const missing = plugins.filter((plugin) => !paths.has(plugin.name));

    if (missing.length > 0) {
      writeLine(
        runtime.stdout,
        `${label}: kept existing rule links; not installed in Grok: ${missing.map((plugin) => plugin.name).join(", ")}`,
      );
    }

    const roots = [pluginsRoot, ...paths.values()];

    const links = plugins.flatMap((plugin) => {
      const path = paths.get(plugin.name);

      return linkRules(rulesHome, plugin, path === undefined ? undefined : join(path, "rules"));
    });

    applyLinks(
      runtime,
      label,
      rulesHome,
      (target) => roots.some((root) => isInside(root, target)),
      links,
      missing.length === 0,
    );
  } catch (error) {
    failures.push({ summary: `${label} rules`, diagnostic: errorMessage(error) });
  }
}
