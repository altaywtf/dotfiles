import {
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  renameSync,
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
import { ownedRule } from "./plugin-rules.ts";

const KnownMarketplaces = Schema.Record(
  Schema.String,
  Schema.Struct({ installLocation: Schema.String }),
);

const MarketplaceCatalog = Schema.Struct({
  plugins: Schema.Array(Schema.Struct({ name: Schema.String, source: Schema.Json })),
});

type RulePlugin = { readonly name: string; readonly marketplaceId: string };

type RuleLink = { readonly path: string; readonly target: string };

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
): void {
  const wanted = new Set<string>();
  const changes: Array<RuleLink> = [];

  for (const link of links) {
    if (wanted.has(link.path)) {
      throw new Error(`Multiple rules target ${link.path}`);
    }

    wanted.add(link.path);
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

    if (target !== undefined && !ownedRule(runtime, link.path).canChange(target)) {
      continue;
    }

    changes.push(link);
  }

  mkdirSync(rulesHome, { recursive: true, mode: 0o700 });

  if (changes.length > 0) {
    const staging = mkdtempSync(join(dirname(rulesHome), ".dotfiles-rules-"));

    try {
      for (const link of changes) {
        symlinkSync(link.target, join(staging, basename(link.path)));
      }

      for (const link of changes) {
        renameSync(join(staging, basename(link.path)), link.path);
        writeLine(runtime.stdout, `${label}: linked rule ${link.path} -> ${link.target}`);
      }
    } finally {
      rmSync(staging, { recursive: true, force: true });
    }
  }

  for (const link of links) {
    if (currentLink(link.path) === link.target) {
      ownedRule(runtime, link.path).remember(link.target);
    }
  }

  for (const name of readdirSync(rulesHome)) {
    const path = join(rulesHome, name);
    const target = currentLink(path);

    if (target !== undefined && owned(resolve(rulesHome, target)) && !wanted.has(path)) {
      const rule = ownedRule(runtime, path);

      if (!rule.canChange(target)) {
        continue;
      }

      rule.remove();
      writeLine(runtime.stdout, `${label}: removed rule link ${path}`);
    }
  }
}

export function syncClaudeRules(
  runtime: Runtime,
  plugins: ReadonlyArray<RulePlugin>,
  failures: Array<SyncFailure>,
  mode: "sync" | "adopt" = "sync",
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
    const marketplaces = readMarketplaces(home);

    const roots = [
      marketplacesRoot,
      ...Object.values(marketplaces).map((entry) => entry.installLocation),
    ];

    const links = plugins.flatMap((plugin) => {
      const marketplace = marketplaces[plugin.marketplaceId];

      const root = marketplace && marketplacePluginRoot(marketplace.installLocation, plugin);

      return linkRules(rulesHome, plugin, root && join(root, "rules"));
    });

    if (mode === "adopt") {
      for (const link of links) {
        if (currentLink(link.path) === link.target) {
          ownedRule(runtime, link.path).remember(link.target);
        }
      }

      return;
    }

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
