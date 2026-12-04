import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  renameSync,
  rmSync,
} from "node:fs";
import { isAbsolute, join, relative, resolve } from "node:path";
import { Schema } from "effect";

import { sanitizeDiagnostic } from "../lib/diagnostics.ts";
import { decodeOrThrow, readJsonFile } from "./decode.ts";
import type { SyncFailure } from "./harness.ts";
import { errorMessage, writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";

export const GROK_BUILD_LABEL = "Grok Build";

const CLI = "grok";
const APP_COMMANDS = ["grok-build", "cursor"] as const;
const GITHUB_SHORTHAND = /^[A-Za-z0-9][A-Za-z0-9._-]*\/[A-Za-z0-9][A-Za-z0-9._-]*$/;
const MANIFEST_DIRS = [".cursor-plugin", ".claude-plugin"] as const;
const ALREADY_UNINSTALLED = /not found|not installed/i;

type GrokBuildPlugin = { marketplace: string; name: string };

const InstalledPlugins = Schema.Array(Schema.Struct({ name: Schema.String }));

const Marketplace = Schema.Struct({
  plugins: Schema.Array(Schema.Struct({ name: Schema.String, source: Schema.Unknown })),
});

const PluginManifest = Schema.Struct({ name: Schema.String });

const McpConfig = Schema.Struct({
  mcpServers: Schema.optional(Schema.Record(Schema.String, Schema.Unknown)),
});

const MCP_FILES = [".mcp.json", "mcp.json"] as const;

export function grokBuildAvailable(runtime: Runtime): boolean {
  return runtime.commandExists(CLI) || appInstalled(runtime);
}

function appInstalled(runtime: Runtime): boolean {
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

function commandFailure(
  runtime: Runtime,
  surface: string,
  args: ReadonlyArray<string>,
): SyncFailure | undefined {
  const result = runtime.run(CLI, args, { stdout: "capture", stderr: "capture" });

  return result.status === 0
    ? undefined
    : {
        diagnostic: sanitizeDiagnostic(`${result.stdout}\n${result.stderr}`),
        summary: `${surface}: ${args.join(" ")} (exit ${result.status})`,
      };
}

function syncCli(
  runtime: Runtime,
  plugins: ReadonlyArray<GrokBuildPlugin>,
  failures: Array<SyncFailure>,
  update: boolean,
): void {
  const surface = `${GROK_BUILD_LABEL} CLI`;

  if (!runtime.commandExists(CLI)) {
    writeLine(runtime.stdout, `Skipping ${surface} plugins: '${CLI}' is not installed`);

    return;
  }

  const listArgs = ["plugin", "list", "--json"];
  const listed = runtime.run(CLI, listArgs, { stdout: "capture", stderr: "capture" });

  if (listed.status !== 0) {
    failures.push({
      diagnostic: sanitizeDiagnostic(`${listed.stdout}\n${listed.stderr}`),
      summary: `${surface}: ${listArgs.join(" ")} (exit ${listed.status})`,
    });

    return;
  }

  const installed = new Set(
    decodeOrThrow(
      Schema.fromJsonString(InstalledPlugins),
      listed.stdout,
      (detail) => `${surface}: unexpected plugin list: ${detail}`,
    ).map((plugin) => plugin.name),
  );

  for (const plugin of plugins) {
    const args = installed.has(plugin.name)
      ? update
        ? ["plugin", "update", plugin.name]
        : undefined
      : ["plugin", "install", plugin.marketplace, "--trust"];

    if (args === undefined) {
      continue;
    }

    writeLine(runtime.stdout, `${surface}: ${CLI} ${args.join(" ")}`);
    const failure = commandFailure(runtime, surface, args);

    if (failure !== undefined) {
      failures.push(failure);
    }
  }

  const pluginsDir = appPluginsDir(runtime);

  for (const plugin of plugins) {
    for (const server of hostedMcpServers(pluginsDir, plugin.name)) {
      const failure = commandFailure(runtime, surface, ["mcp", "disable", server]);

      if (failure !== undefined) {
        failures.push(failure);
      }
    }
  }
}

function insideDir(dir: string, path: string): boolean {
  const offset = relative(dir, path);

  return offset === "" || (!offset.startsWith("..") && !isAbsolute(offset));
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

    if (!insideDir(checkout, root)) {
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

    const target = join(localDir, plugin.name);
    rmSync(target, { force: true, recursive: true });
    renameSync(next, target);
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

function marketplaceVersions(pluginsDir: string, name: string): Array<string> {
  return childDirs(join(pluginsDir, "cache")).flatMap((marketplace) =>
    childDirs(join(marketplace, name)).filter((version) =>
      existsSync(join(version, ".cache-complete")),
    ),
  );
}

function marketplaceInstalled(pluginsDir: string, name: string): boolean {
  return marketplaceVersions(pluginsDir, name).length > 0;
}

function hostedMcpServers(pluginsDir: string, name: string): Array<string> {
  const servers = marketplaceVersions(pluginsDir, name).flatMap((version) =>
    MCP_FILES.flatMap((file) => {
      const path = join(version, file);

      if (!existsSync(path)) {
        return [];
      }

      const label = `Invalid MCP config at ${path}`;

      const config = decodeOrThrow(McpConfig, readJsonFile(path, label), (detail) => {
        return `${label}: ${detail}`;
      });

      return Object.keys(config.mcpServers ?? {});
    }),
  );

  return [...new Set(servers)];
}

function syncApp(
  runtime: Runtime,
  plugins: ReadonlyArray<GrokBuildPlugin>,
  failures: Array<SyncFailure>,
  update: boolean,
): void {
  const surface = `${GROK_BUILD_LABEL} app`;

  if (!appInstalled(runtime)) {
    writeLine(runtime.stdout, `Skipping ${surface} plugins: '${APP_COMMANDS[0]}' is not installed`);

    return;
  }

  const pluginsDir = appPluginsDir(runtime);
  const localDir = join(pluginsDir, "local");

  for (const plugin of plugins) {
    const target = join(localDir, plugin.name);

    if (marketplaceInstalled(pluginsDir, plugin.name)) {
      if (existsSync(target)) {
        writeLine(
          runtime.stdout,
          `${surface}: remove ${plugin.name}, installed from a marketplace`,
        );
        rmSync(target, { force: true, recursive: true });
      }

      continue;
    }

    if (!update && existsSync(target)) {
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

export function syncGrokBuildPlugins(
  runtime: Runtime,
  plugins: ReadonlyArray<GrokBuildPlugin>,
  failures: Array<SyncFailure>,
  update: boolean,
): void {
  if (plugins.length === 0) {
    writeLine(runtime.stdout, `No ${GROK_BUILD_LABEL} plugins are selected for this profile`);

    return;
  }

  syncCli(runtime, plugins, failures, update);
  syncApp(runtime, plugins, failures, update);
}

export function removeGrokBuildPlugin(
  runtime: Runtime,
  plugin: GrokBuildPlugin,
  failures: Array<SyncFailure>,
): boolean {
  let removed = true;

  if (runtime.commandExists(CLI)) {
    const args = ["plugin", "uninstall", plugin.name, "--confirm"];
    writeLine(runtime.stdout, `${GROK_BUILD_LABEL} CLI: ${CLI} ${args.join(" ")}`);
    const result = runtime.run(CLI, args, { stdout: "capture", stderr: "capture" });
    const output = `${result.stdout}\n${result.stderr}`;

    if (result.status !== 0 && !ALREADY_UNINSTALLED.test(output)) {
      removed = false;
      failures.push({
        diagnostic: sanitizeDiagnostic(output),
        summary: `${GROK_BUILD_LABEL} CLI: ${args.join(" ")} (exit ${result.status})`,
      });
    }
  }

  writeLine(runtime.stdout, `${GROK_BUILD_LABEL} app: remove ${plugin.name}`);
  rmSync(join(appPluginsDir(runtime), "local", plugin.name), { force: true, recursive: true });

  return removed;
}
