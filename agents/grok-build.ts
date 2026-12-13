import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
} from "node:fs";
import { isDeepStrictEqual } from "node:util";
import type { Plugin } from "./plugins.ts";
import { marketplacePluginRoot, readMarketplaces } from "./rule-links.ts";
import { isAbsolute, join, relative, resolve } from "node:path";
import { Schema } from "effect";

import { errorMessage, sanitizeDiagnostic } from "../lib/diagnostics.ts";
import { decodeOrThrow, readJsonFile } from "./decode.ts";
import type { SyncFailure } from "./harness.ts";
import { writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";
import { isInside } from "../lib/paths.ts";

export const GROK_BUILD_LABEL = "Grok Build";

const APP_COMMANDS = ["grok-build", "cursor"] as const;
const GITHUB_SHORTHAND = /^[A-Za-z0-9][A-Za-z0-9._-]*\/[A-Za-z0-9][A-Za-z0-9._-]*$/;
const MANIFEST_DIRS = [".cursor-plugin", ".claude-plugin"] as const;

type GrokBuildPlugin = Pick<Plugin, "marketplace" | "marketplaceId" | "name">;

const Marketplace = Schema.Struct({
  plugins: Schema.Array(Schema.Struct({ name: Schema.String, source: Schema.Unknown })),
});

const PluginManifest = Schema.Struct({ name: Schema.String });

export function grokBuildAvailable(runtime: Runtime): boolean {
  return APP_COMMANDS.some((command) => runtime.commandExists(command));
}

function homeDir(runtime: Runtime): string {
  const home = runtime.env.HOME;

  if (home === undefined || !isAbsolute(home)) {
    throw new Error("HOME must be an absolute path to sync Grok Build plugins");
  }

  return home;
}

function appPluginsDir(runtime: Runtime): string {
  return join(homeDir(runtime), ".cursor", "plugins");
}

function readManifestName(path: string): string | undefined {
  return existsSync(path)
    ? decodeOrThrow(
        PluginManifest,
        readJsonFile(path, `Invalid plugin manifest at ${path}`),
        (detail) => `Invalid plugin manifest at ${path}: ${detail}`,
      ).name
    : undefined;
}

function pluginRoot(checkout: string, name: string): string {
  for (const dir of MANIFEST_DIRS) {
    const path = join(checkout, dir, "marketplace.json");

    if (!existsSync(path)) {
      continue;
    }

    const label = `Invalid marketplace at ${path}`;

    const entry = decodeOrThrow(Marketplace, readJsonFile(path, label), (detail) => {
      return `${label}: ${detail}`;
    }).plugins.find((plugin) => plugin.name === name);

    if (entry === undefined) {
      continue;
    }

    const source = decodeOrThrow(
      Schema.String,
      entry.source,
      () => `${label}: ${name} needs a relative path source`,
    );

    const root = resolve(checkout, source);

    if (!isInside(checkout, root)) {
      throw new Error(`${label}: ${name} source escapes the marketplace`);
    }

    return root;
  }

  const manifests = [...MANIFEST_DIRS.map((dir) => join(checkout, dir)), checkout].map((dir) =>
    join(dir, "plugin.json"),
  );

  if (manifests.some((path) => readManifestName(path) === name)) {
    return checkout;
  }

  throw new Error(`No plugin named ${name} in ${checkout}`);
}

function writeAppManifest(dir: string): void {
  const target = join(dir, ".cursor-plugin", "plugin.json");

  if (existsSync(target)) {
    return;
  }

  const source = [join(dir, ".claude-plugin", "plugin.json"), join(dir, "plugin.json")].find(
    (path) => existsSync(path),
  );

  if (source === undefined) {
    throw new Error(`No plugin manifest in ${dir}`);
  }

  mkdirSync(join(dir, ".cursor-plugin"), { recursive: true });
  cpSync(source, target);
}

function checkoutSource(runtime: Runtime, marketplace: string, staging: string): string {
  if (isAbsolute(marketplace)) {
    return marketplace;
  }

  const url = GITHUB_SHORTHAND.test(marketplace)
    ? `https://github.com/${marketplace}.git`
    : marketplace;

  const checkout = join(staging, "checkout");

  const result = runtime.run("git", ["clone", "--depth", "1", "--quiet", url, checkout], {
    stdout: "capture",
    stderr: "capture",
  });

  if (result.status !== 0) {
    throw new Error(`git clone ${url} failed (exit ${result.status})\n${result.stderr}`);
  }

  return checkout;
}

function recoverLocal(pluginsDir: string, name: string): void {
  const backup = join(pluginsDir, ".dotfiles-previous", name);

  if (!existsSync(backup)) {
    return;
  }

  const target = join(pluginsDir, "local", name);

  if (existsSync(target)) {
    rmSync(backup, { recursive: true });
  } else {
    mkdirSync(join(pluginsDir, "local"), { recursive: true });
    renameSync(backup, target);
  }
}

function publishLocal(pluginsDir: string, name: string, next: string): void {
  const target = join(pluginsDir, "local", name);

  if (!existsSync(target)) {
    renameSync(next, target);

    return;
  }

  const previous = join(pluginsDir, ".dotfiles-previous");
  mkdirSync(previous, { recursive: true });
  renameSync(target, join(previous, name));

  try {
    renameSync(next, target);
  } finally {
    recoverLocal(pluginsDir, name);
  }
}

function installAppPlugin(runtime: Runtime, plugin: GrokBuildPlugin): void {
  const pluginsDir = appPluginsDir(runtime);
  const localDir = join(pluginsDir, "local");
  mkdirSync(localDir, { recursive: true });
  const staging = mkdtempSync(join(pluginsDir, ".dotfiles-"));

  try {
    const checkout = checkoutSource(runtime, plugin.marketplace, staging);
    const root = pluginRoot(checkout, plugin.name);
    const next = join(staging, "plugin");
    const gitDir = join(root, ".git");
    cpSync(root, next, { dereference: true, recursive: true, filter: (path) => path !== gitDir });
    writeAppManifest(next);

    publishLocal(pluginsDir, plugin.name, next);
  } finally {
    rmSync(staging, { force: true, recursive: true });
  }
}

function childDirs(dir: string): Array<string> {
  return existsSync(dir)
    ? readdirSync(dir, { withFileTypes: true })
        .filter((entry) => entry.isDirectory())
        .map((entry) => join(dir, entry.name))
    : [];
}

function marketplaceVersions(pluginsDir: string, plugin: GrokBuildPlugin): Array<string> {
  const sources = new Set([plugin.marketplaceId]);

  if (GITHUB_SHORTHAND.test(plugin.marketplace)) {
    sources.add(plugin.marketplace.replace("/", "-"));
  }

  return [...sources].flatMap((marketplace) =>
    childDirs(join(pluginsDir, "cache", marketplace, plugin.name)).filter((version) =>
      existsSync(join(version, ".cache-complete")),
    ),
  );
}

function guidance(root: string) {
  const files = [
    ...childDirs(join(root, "skills")).map((dir) => join(dir, "SKILL.md")),
    ...(existsSync(join(root, "rules"))
      ? readdirSync(join(root, "rules"))
          .filter((name) => name.endsWith(".mdc"))
          .map((name) => join(root, "rules", name))
      : []),
  ];

  return files
    .filter(existsSync)
    .sort()
    .map((file) => [relative(root, file), readFileSync(file, "utf8")]);
}

export function grokPluginStatus(runtime: Runtime, plugin: Plugin) {
  const directory = appPluginsDir(runtime);
  const local = join(directory, "local", plugin.name);
  const copies = marketplaceVersions(directory, plugin);

  if (existsSync(local)) {
    copies.push(local);
  }

  if (copies.length === 0) {
    return "missing";
  }

  const source = readMarketplaces(homeDir(runtime))[plugin.marketplaceId]?.installLocation;
  const root = source && marketplacePluginRoot(source, plugin);

  if (!root || !existsSync(root)) {
    return "unknown";
  }

  const expected = guidance(root);

  if (expected.length === 0) {
    return "unknown";
  }

  const matches = copies.filter((copy) => isDeepStrictEqual(guidance(copy), expected));

  if (matches.length === 0) {
    return "stale";
  }

  return matches.length === copies.length ? "current" : "mixed";
}

export function syncGrokBuildPlugins(
  runtime: Runtime,
  plugins: ReadonlyArray<GrokBuildPlugin>,
  failures: Array<SyncFailure>,
  update: boolean,
  replacements: ReadonlySet<string>,
): void {
  const surface = `${GROK_BUILD_LABEL} app`;

  if (!grokBuildAvailable(runtime)) {
    writeLine(runtime.stdout, `Skipping ${surface} plugins: '${APP_COMMANDS[0]}' is not installed`);

    return;
  }

  const pluginsDir = appPluginsDir(runtime);
  const localDir = join(pluginsDir, "local");

  for (const plugin of plugins) {
    recoverLocal(pluginsDir, plugin.name);
    const target = join(localDir, plugin.name);

    if (marketplaceVersions(pluginsDir, plugin).length > 0) {
      if (existsSync(target)) {
        writeLine(
          runtime.stdout,
          `${surface}: remove ${plugin.name}, installed from a marketplace`,
        );
        rmSync(target, { force: true, recursive: true });
      }

      continue;
    }

    if (!update && !replacements.has(plugin.name) && existsSync(target)) {
      continue;
    }

    writeLine(runtime.stdout, `${surface}: install ${plugin.name} from ${plugin.marketplace}`);

    try {
      installAppPlugin(runtime, plugin);
    } catch (error) {
      failures.push({
        diagnostic: sanitizeDiagnostic(errorMessage(error)),
        summary: `${surface}: install ${plugin.name}`,
      });
    }
  }
}

export function removeGrokBuildPlugin(runtime: Runtime, plugin: GrokBuildPlugin): void {
  writeLine(runtime.stdout, `${GROK_BUILD_LABEL} app: remove ${plugin.name}`);
  recoverLocal(appPluginsDir(runtime), plugin.name);
  rmSync(join(appPluginsDir(runtime), "local", plugin.name), { force: true, recursive: true });
}
