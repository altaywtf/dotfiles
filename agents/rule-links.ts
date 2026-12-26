import {
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readlinkSync,
  rmSync,
  symlinkSync,
} from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { Schema } from "effect";

import { decodeOrThrow, readJsonFile } from "./decode.ts";
import type { SyncFailure } from "./harness.ts";
import { writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";
import { errorMessage } from "../lib/diagnostics.ts";
import { isInside } from "../lib/paths.ts";
import { ownedRule, pluginRules } from "./plugin-rules.ts";

const KnownMarketplaces = Schema.Record(
  Schema.String,
  Schema.Struct({ installLocation: Schema.String }),
);

const MarketplaceCatalog = Schema.Struct({
  plugins: Schema.Array(Schema.Struct({ name: Schema.String, source: Schema.Json })),
});

type RulePlugin = { readonly name: string; readonly marketplaceId: string };

export function readMarketplaces(home: string) {
  const knownPath = join(home, ".claude/plugins/known_marketplaces.json");

  return existsSync(knownPath)
    ? decodeOrThrow(
        KnownMarketplaces,
        readJsonFile(knownPath, knownPath),
        (detail) => `${knownPath}: ${detail}`,
      )
    : {};
}

export function marketplacePluginRoot(
  installLocation: string,
  plugin: RulePlugin,
): string | undefined {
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

  if (!Schema.is(Schema.String)(entry.source)) {
    throw new Error(`${catalogPath}: ${plugin.name} has no local source path`);
  }

  const root = resolve(installLocation, entry.source);

  if (!isInside(installLocation, root)) {
    throw new Error(`${catalogPath}: ${plugin.name} source escapes the marketplace`);
  }

  return root;
}

function currentLink(path: string): string | undefined {
  return lstatSync(path, { throwIfNoEntry: false })?.isSymbolicLink()
    ? readlinkSync(path)
    : undefined;
}

export const ruleFolder = (root: string) => join(root, "rules");

export const claudeRuleLink = (home: string, { name, marketplaceId }: RulePlugin) =>
  join(home, ".claude/rules", `${name}@${marketplaceId}`);

const syncedLink = (path: string, target: string) =>
  basename(target) === "rules" ||
  (basename(dirname(target)) === "rules" && path.endsWith(`-${basename(target)}`));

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

  try {
    const marketplaces = readMarketplaces(home);

    const roots = [
      join(home, ".claude/plugins/marketplaces"),
      ...Object.values(marketplaces).map((entry) => entry.installLocation),
    ];

    const owned = (path: string, target: string) =>
      roots.some((root) => isInside(root, resolve(dirname(path), target)));

    const links = new Map<string, string>();
    const missing: Array<string> = [];

    for (const plugin of plugins) {
      const marketplace = marketplaces[plugin.marketplaceId];
      const root = marketplace && marketplacePluginRoot(marketplace.installLocation, plugin);

      if (!root || !existsSync(root)) {
        missing.push(`${plugin.name}@${plugin.marketplaceId}`);
        continue;
      }

      if (pluginRules(ruleFolder(root)).length === 0) {
        continue;
      }

      const path = claudeRuleLink(home, plugin);
      const target = currentLink(path);

      if (target === undefined && existsSync(path)) {
        throw new Error(`${path} is not a link; move it to keep it`);
      }

      if (target !== undefined && !owned(path, target)) {
        throw new Error(`${path} links to ${target}; remove it to link ${ruleFolder(root)}`);
      }

      links.set(path, ruleFolder(root));
    }

    const rulesHome = join(home, ".claude/rules");
    mkdirSync(rulesHome, { recursive: true, mode: 0o700 });

    for (const [path, target] of links) {
      if (currentLink(path) !== target) {
        rmSync(path, { force: true });
        symlinkSync(target, path);
        writeLine(runtime.stdout, `${label}: linked rules ${path} -> ${target}`);
      }
    }

    if (missing.length > 0) {
      writeLine(
        runtime.stderr,
        `${label}: kept old rule links; no marketplace checkout for ${missing.join(", ")}`,
      );

      return;
    }

    for (const name of readdirSync(rulesHome)) {
      const path = join(rulesHome, name);
      const target = currentLink(path);

      if (
        target !== undefined &&
        !links.has(path) &&
        owned(path, target) &&
        syncedLink(path, target)
      ) {
        ownedRule(runtime, path).remove();
        writeLine(runtime.stdout, `${label}: removed rule link ${path}`);
      }
    }
  } catch (error) {
    failures.push({ summary: `${label} rules`, diagnostic: errorMessage(error) });
  }
}
