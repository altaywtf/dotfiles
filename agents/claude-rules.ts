import {
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readlinkSync,
  rmSync,
  symlinkSync,
} from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { Schema } from "effect";

import { decodeOrThrow, readJsonFile } from "./decode.ts";
import type { SyncFailure } from "./harness.ts";
import { errorMessage, writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";

const KnownMarketplaces = Schema.Record(
  Schema.String,
  Schema.Struct({ installLocation: Schema.String }),
);

const MarketplaceCatalog = Schema.Struct({
  plugins: Schema.Array(Schema.Struct({ name: Schema.String, source: Schema.Unknown })),
});

type RulePlugin = { readonly name: string; readonly marketplaceId: string };

type RuleLink = { readonly path: string; readonly target: string };

function inside(root: string, path: string): boolean {
  const offset = relative(root, path);

  return offset === "" || (!offset.startsWith("..") && !offset.startsWith("/"));
}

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

  if (!inside(installLocation, root)) {
    throw new Error(`${catalogPath}: ${plugin.name} source escapes the marketplace`);
  }

  return join(root, "rules");
}

function desiredLinks(
  rulesHome: string,
  marketplaces: Readonly<Record<string, { readonly installLocation: string }>>,
  plugins: ReadonlyArray<RulePlugin>,
): Array<RuleLink> {
  return plugins.flatMap((plugin) => {
    const marketplace = marketplaces[plugin.marketplaceId];

    const rulesDir =
      marketplace === undefined ? undefined : pluginRulesDir(marketplace.installLocation, plugin);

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
  });
}

function currentLink(path: string): string | undefined {
  try {
    return lstatSync(path).isSymbolicLink() ? readlinkSync(path) : undefined;
  } catch {
    return undefined;
  }
}

export function syncClaudeRules(
  runtime: Runtime,
  plugins: ReadonlyArray<RulePlugin>,
  failures: Array<SyncFailure>,
): void {
  const home = runtime.env.HOME;

  if (home === undefined) {
    failures.push({ summary: "Claude Code rules: HOME is not set", diagnostic: "" });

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

    const owned = (target: string) =>
      [marketplacesRoot, ...Object.values(marketplaces).map((entry) => entry.installLocation)].some(
        (root) => inside(root, target),
      );

    const links = desiredLinks(rulesHome, marketplaces, plugins);
    const wanted = new Map(links.map((link) => [link.path, link.target]));

    mkdirSync(rulesHome, { recursive: true, mode: 0o700 });

    for (const name of readdirSync(rulesHome)) {
      const path = join(rulesHome, name);
      const target = currentLink(path);

      if (target !== undefined && owned(target) && !wanted.has(path)) {
        rmSync(path, { force: true });
        writeLine(runtime.stdout, `Claude Code: removed rule link ${path}`);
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

      if (target !== undefined && !owned(target)) {
        throw new Error(`${link.path} links to ${target}; remove it to link ${link.target}`);
      }

      rmSync(link.path, { force: true });
      mkdirSync(dirname(link.path), { recursive: true });
      symlinkSync(link.target, link.path);
      writeLine(runtime.stdout, `Claude Code: linked rule ${link.path} -> ${link.target}`);
    }
  } catch (error) {
    failures.push({ summary: "Claude Code rules", diagnostic: errorMessage(error) });
  }
}
