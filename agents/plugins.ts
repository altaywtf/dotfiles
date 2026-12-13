#!/usr/bin/env node

import { errorMessage, sanitizeDiagnostic } from "../lib/diagnostics.ts";

import { statSync } from "node:fs";
import { isAbsolute, join, resolve } from "node:path";
import { Effect, Schema } from "effect";

import { runMain } from "../lib/program.ts";
import { readProfileModel, requireProfile } from "../profiles/model.ts";
import type { AgentLayer } from "../profiles/model.ts";
import { decodeOr, decodeOrThrow, readJsonFile } from "./decode.ts";
import {
  composeLayers,
  HARNESS_INFO,
  HARNESSES,
  parseSyncArgs,
  PLUGIN_HARNESSES,
  PluginLockedHarnesses,
  PluginManifestHarnesses,
  reportSyncFailures,
  SafeName,
  safeName,
} from "./harness.ts";
import { openCodeAvailable, syncOpenCode } from "./opencode.ts";
import { syncClaudeRules } from "./rule-links.ts";
import { syncCodexRules } from "./codex-rules.ts";
import type { Harness, PluginHarness, SyncFailure } from "./harness.ts";
import {
  GROK_BUILD_LABEL,
  grokBuildAvailable,
  removeGrokBuildPlugin,
  syncGrokBuildPlugins,
} from "./grok-build.ts";
import { readLocalOverlay } from "./local.ts";
import { planOwnership } from "./ownership.ts";
import { writeAgentTrust } from "./agent-trust.ts";
import {
  guardOverlay,
  managedLockLocation,
  readLockFile,
  readOverlayOwnership,
  withManagedLock,
  writeLockFile,
} from "./lock.ts";
import type { OverlayOwnership } from "./lock.ts";
import { createRuntime, resolveProfileName, writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";

export { PLUGIN_HARNESSES } from "./harness.ts";

const GITHUB_MARKETPLACE = /^[A-Za-z0-9][A-Za-z0-9._-]*\/[A-Za-z0-9][A-Za-z0-9._-]*$/;
const SCP_MARKETPLACE = /^[A-Za-z0-9._-]+@[A-Za-z0-9.-]+:[^\s]+$/;

function isMarketplaceSource(source: string): boolean {
  if (GITHUB_MARKETPLACE.test(source) || SCP_MARKETPLACE.test(source)) {
    return true;
  }

  if (isAbsolute(source)) {
    return true;
  }

  if (!URL.canParse(source)) {
    return false;
  }

  const url = new URL(source);

  return (
    (url.protocol === "https:" && url.username === "" && url.password === "") ||
    (url.protocol === "ssh:" && url.password === "")
  );
}

const MarketplaceSource = Schema.String.check(Schema.makeFilter(isMarketplaceSource));

const MarketplaceId = safeName("marketplaceId must be a safe name");

const PluginIdentity = Schema.Struct({ marketplace: MarketplaceSource, name: SafeName });

const PluginEntry = Schema.Struct({
  marketplace: MarketplaceSource,
  name: SafeName,
  marketplaceId: Schema.optionalKey(MarketplaceId),
  harnesses: PluginManifestHarnesses,
});

const LockedPluginIdentity = Schema.Struct({
  marketplace: MarketplaceSource,
  marketplaceId: SafeName,
  name: SafeName,
  harnesses: Schema.Unknown,
});

const Plugin = Schema.Struct({
  marketplace: MarketplaceSource,
  marketplaceId: SafeName,
  name: SafeName,
  harnesses: PluginLockedHarnesses,
});

export type Plugin = typeof Plugin.Type;

const PluginManifest = Schema.Struct({ plugins: Schema.Unknown });

const PluginLockDocument = Schema.Struct({
  version: Schema.Literal(1),
  plugins: Schema.Array(Schema.Unknown),
});

type PlannedCommand = {
  command: string;
  args: ReadonlyArray<string>;
  marketplace?: string;
  plugin?: string;
  refresh?: boolean;
};

type PluginFailure = SyncFailure;

type HarnessSpec = {
  binary: string;
  label: string;
  marketplaceArgs?: (plugin: Plugin) => Array<string>;
  upgradeMarketplaceArgs?: (plugin: Plugin) => Array<string>;
  installArgs?: (plugin: Plugin) => Array<string>;
  updateArgs?: (plugin: Plugin) => Array<string>;
};

const HARNESS_SPECS: Record<Harness, HarnessSpec> = {
  claude: {
    ...HARNESS_INFO.claude,
    marketplaceArgs: (plugin) => ["plugin", "marketplace", "add", plugin.marketplace],
    installArgs: (plugin) => ["plugin", "install", pluginRef(plugin)],
    updateArgs: (plugin) => ["plugin", "update", pluginRef(plugin), "-y"],
  },
  codex: {
    ...HARNESS_INFO.codex,
    marketplaceArgs: (plugin) => ["plugin", "marketplace", "add", plugin.marketplace],
    upgradeMarketplaceArgs: (plugin) =>
      isAbsolute(plugin.marketplace)
        ? []
        : ["plugin", "marketplace", "upgrade", plugin.marketplaceId],
    installArgs: (plugin) => ["plugin", "add", pluginRef(plugin)],
  },
};

export function pluginRef(plugin: Plugin): string {
  return `${plugin.name}@${plugin.marketplaceId}`;
}

function readPlugin(value: unknown, context: string): Plugin {
  const { name } = decodeOr(
    PluginIdentity,
    value,
    `${context}: expected a marketplace (owner/repo, HTTPS or SSH Git URL without credentials, or absolute path) and a safe plugin name`,
  );

  const entry = decodeOrThrow(PluginEntry, value, (detail) => `${context}: ${name} ${detail}`);

  const marketplaceId =
    entry.marketplaceId ??
    (GITHUB_MARKETPLACE.test(entry.marketplace) ? entry.marketplace.split("/")[1] : undefined);

  if (marketplaceId === undefined) {
    throw new Error(
      `${context}: ${name} needs a marketplaceId because its marketplace is not owner/repo`,
    );
  }

  return {
    marketplace: entry.marketplace,
    marketplaceId: decodeOrThrow(
      MarketplaceId,
      marketplaceId,
      (detail) => `${context}: ${name} ${detail}`,
    ),
    name,
    harnesses: entry.harnesses,
  };
}

function parsePlugins(value: unknown, context: string): Array<Plugin> {
  const entries = decodeOr(
    Schema.Array(Schema.Unknown),
    value,
    `${context}: expected a plugins array`,
  );

  const plugins = entries.map((plugin) => readPlugin(plugin, context));
  const refs = new Set<string>();

  for (const plugin of plugins) {
    const ref = pluginRef(plugin);

    if (refs.has(ref)) {
      throw new Error(`${context}: ${ref} is defined more than once`);
    }

    refs.add(ref);
  }

  return plugins;
}

export function readPlugins(manifestPath: string): Array<Plugin> {
  const context = `Invalid plugins manifest at ${manifestPath}`;

  const { plugins } = decodeOr(
    PluginManifest,
    readJsonFile(manifestPath, context),
    `${context}: expected a plugins array`,
  );

  return parsePlugins(plugins, context);
}

export type PluginLayer = AgentLayer | "local";

export function readLayeredPlugins(
  repoDir: string,
  profile: string,
  layers: ReadonlyArray<AgentLayer>,
): {
  layers: ReadonlyArray<PluginLayer>;
  plugins: Array<Plugin>;
  localPath?: string;
  localNames?: Array<string>;
} {
  if (layers.length === 0) {
    throw new Error(`Profile ${profile} does not manage agent plugins`);
  }

  const manifests = new Map<PluginLayer, Array<Plugin>>();

  for (const layer of ["developer", "workstation", "devbox", "personal"] as const) {
    manifests.set(layer, readPlugins(join(repoDir, "agents", "plugins", `${layer}.json`)));
  }

  const selected: Array<PluginLayer> = [...layers];
  const local = readLocalOverlay(repoDir);

  if (local?.document.plugins !== undefined) {
    manifests.set(
      "local",
      parsePlugins(local.document.plugins, `Invalid local agent overlay at ${local.path}`),
    );
    selected.push("local");
  }

  const plugins = composeLayers(
    selected,
    manifests,
    pluginRef,
    (ref) => `Invalid layered plugins: ${ref} is defined more than once`,
  );

  const marketplaceIds = new Map<string, string>();

  for (const plugin of plugins) {
    const known = marketplaceIds.get(plugin.marketplace);

    if (known !== undefined && known !== plugin.marketplaceId) {
      throw new Error(
        `Invalid layered plugins: ${plugin.marketplace} is registered as both ${known} and ${plugin.marketplaceId}`,
      );
    }

    marketplaceIds.set(plugin.marketplace, plugin.marketplaceId);
  }

  return selected.includes("local") && local
    ? {
        layers: selected,
        plugins,
        localPath: local.path,
        localNames: (manifests.get("local") ?? []).map(pluginRef),
      }
    : { layers: selected, plugins };
}

type PluginLock = {
  version: 1;
  plugins: Array<Plugin>;
  overlays?: OverlayOwnership;
};

function readLockedPlugin(value: unknown, lockPath: string): Plugin {
  const label = `Invalid managed plugins lock at ${lockPath}`;

  const { name } = decodeOr(
    LockedPluginIdentity,
    value,
    `${label}: expected explicit marketplace, marketplaceId, name, and harnesses`,
  );

  return decodeOrThrow(Plugin, value, (detail) => `${label}: ${name} ${detail}`);
}

function readPluginLock(lockPath: string): Array<Plugin> | undefined {
  const parsed = readLockFile(lockPath, "plugins");

  if (parsed === undefined) {
    return undefined;
  }

  const lock = decodeOr(
    PluginLockDocument,
    parsed,
    `Invalid managed plugins lock at ${lockPath}: expected version 1 and a plugins array`,
  );

  const plugins = lock.plugins.map((plugin) => readLockedPlugin(plugin, lockPath));
  const refs = plugins.map(pluginRef);

  if (new Set(refs).size !== refs.length) {
    throw new Error(`Invalid managed plugins lock at ${lockPath}: plugin refs must be unique`);
  }

  return plugins;
}

function writePluginLock(
  lockPath: string,
  plugins: ReadonlyArray<Plugin>,
  overlays?: OverlayOwnership,
): void {
  const lock: PluginLock = { version: 1, plugins: [...plugins], overlays };
  writeLockFile(lockPath, lock);
}

function withKept(next: ReadonlyArray<Plugin>, kept: ReadonlyArray<Plugin>): Array<Plugin> {
  const merged = new Map(next.map((plugin) => [pluginRef(plugin), plugin]));

  for (const plugin of kept) {
    const current = merged.get(pluginRef(plugin));
    merged.set(pluginRef(plugin), {
      ...plugin,
      harnesses: PLUGIN_HARNESSES.filter(
        (harness) => plugin.harnesses.includes(harness) || current?.harnesses.includes(harness),
      ),
    });
  }

  return [...merged.values()];
}

function uninstallArgs(harness: Harness, plugin: Plugin): Array<string> {
  switch (harness) {
    case "claude":
      return ["plugin", "uninstall", "-y", pluginRef(plugin)];
    case "codex":
      return ["plugin", "remove", pluginRef(plugin)];
  }
}

function alreadyUninstalled(harness: Harness, output: string): boolean {
  return (
    harness === "claude" &&
    /not found in installed plugins|is not installed in user scope/.test(output)
  );
}

function nameSlots(
  harness: "grok-build" | "antigravity",
  previous: ReadonlyArray<Plugin>,
  selected: ReadonlyArray<Plugin>,
) {
  const claimed = new Set<string>();
  const replacements = new Set<string>();

  for (const plugin of selected) {
    if (!plugin.harnesses.includes(harness)) {
      continue;
    }

    if (claimed.has(plugin.name)) {
      throw new Error(`Conflicting sources for ${plugin.name} on ${harness}`);
    }

    claimed.add(plugin.name);

    if (
      previous.some(
        (old) =>
          old.name === plugin.name &&
          old.harnesses.includes(harness) &&
          (old.marketplace !== plugin.marketplace || old.marketplaceId !== plugin.marketplaceId),
      )
    ) {
      replacements.add(plugin.name);
    }
  }

  return { claimed, replacements };
}

function removeStalePlugins(
  runtime: Runtime,
  stale: ReadonlyArray<Plugin>,
  slots: Record<"grok-build" | "antigravity", ReturnType<typeof nameSlots>>,
  available: ReadonlyArray<PluginHarness>,
  failures: Array<PluginFailure>,
): Array<Plugin> {
  const leftover: Array<Plugin> = [];

  for (const plugin of stale) {
    const leftoverHarnesses: Array<PluginHarness> = [];

    for (const harness of plugin.harnesses) {
      if (harness === "opencode") {
        continue;
      }

      if (
        (harness === "antigravity" || harness === "grok-build") &&
        available.includes(harness) &&
        slots[harness].claimed.has(plugin.name)
      ) {
        continue;
      }

      if (harness === "antigravity") {
        if (!available.includes(harness)) {
          leftoverHarnesses.push(harness);
          writeLine(runtime.stdout, "Skipping Antigravity plugin removal: 'agy' is not installed");
        } else if (!removeAgyPlugin(runtime, plugin, failures)) {
          leftoverHarnesses.push(harness);
        }

        continue;
      }

      if (harness === "grok-build") {
        if (!available.includes(harness)) {
          leftoverHarnesses.push(harness);
          writeLine(
            runtime.stdout,
            `Skipping ${GROK_BUILD_LABEL} plugin removal: app is not installed`,
          );
        } else {
          removeGrokBuildPlugin(runtime, plugin);
        }

        continue;
      }

      const spec = HARNESS_SPECS[harness];

      if (!runtime.commandExists(spec.binary)) {
        leftoverHarnesses.push(harness);
        writeLine(
          runtime.stdout,
          `Skipping ${spec.label} plugin removal: '${spec.binary}' is not installed`,
        );
        continue;
      }

      if (!available.includes(harness)) {
        leftoverHarnesses.push(harness);
        continue;
      }

      const args = uninstallArgs(harness, plugin);

      writeLine(
        runtime.stdout,
        `Removing stale managed plugin: ${pluginRef(plugin)} from ${spec.label}`,
      );
      const result = runtime.run(spec.binary, args, { stdout: "capture", stderr: "capture" });

      if (
        result.status !== 0 &&
        alreadyUninstalled(harness, `${result.stdout}\n${result.stderr}`)
      ) {
        writeLine(runtime.stdout, `${spec.label}: ${pluginRef(plugin)} is already uninstalled`);
      } else if (result.status !== 0) {
        leftoverHarnesses.push(harness);
        failures.push({
          diagnostic: sanitizeDiagnostic(`${result.stdout}\n${result.stderr}`),
          summary: `${spec.label}: ${args.join(" ")} (exit ${result.status})`,
        });
      }
    }

    if (leftoverHarnesses.length > 0) {
      leftover.push({ ...plugin, harnesses: leftoverHarnesses });
    }
  }

  return leftover;
}

function planHarness(
  harness: Harness,
  plugins: ReadonlyArray<Plugin>,
  options: { update?: boolean } = {},
): Array<PlannedCommand> {
  const spec = HARNESS_SPECS[harness];
  const selected = plugins.filter((plugin) => plugin.harnesses.includes(harness));
  const planned: Array<PlannedCommand> = [];
  const marketplaces = new Set<string>();

  const marketplaceArgs = spec.marketplaceArgs;

  if (marketplaceArgs !== undefined) {
    for (const plugin of selected) {
      if (marketplaces.has(plugin.marketplace)) {
        continue;
      }

      marketplaces.add(plugin.marketplace);
      planned.push({
        command: spec.binary,
        args: marketplaceArgs(plugin),
        marketplace: plugin.marketplace,
      });
      const upgradeArgs = spec.upgradeMarketplaceArgs?.(plugin) ?? [];

      if (options.update === true && upgradeArgs.length > 0) {
        planned.push({
          command: spec.binary,
          args: upgradeArgs,
          marketplace: plugin.marketplace,
          refresh: true,
        });
      }
    }
  }

  const installArgs = spec.installArgs;

  if (installArgs === undefined) {
    return planned;
  }

  for (const plugin of selected) {
    planned.push({
      command: spec.binary,
      args: installArgs(plugin),
      marketplace: plugin.marketplace,
      plugin: pluginRef(plugin),
    });
  }

  if (options.update === true && spec.updateArgs !== undefined) {
    for (const plugin of selected) {
      planned.push({
        command: spec.binary,
        args: spec.updateArgs(plugin),
        marketplace: plugin.marketplace,
        plugin: pluginRef(plugin),
        refresh: true,
      });
    }
  }

  return planned;
}

function applyHarness(
  runtime: Runtime,
  harness: Harness,
  plugins: ReadonlyArray<Plugin>,
  available: ReadonlyArray<PluginHarness>,
  failures: Array<PluginFailure>,
  update: boolean,
): void {
  const spec = HARNESS_SPECS[harness];
  const selected = plugins.filter((plugin) => plugin.harnesses.includes(harness));

  if (!runtime.commandExists(spec.binary)) {
    writeLine(runtime.stdout, `Skipping ${spec.label} plugins: '${spec.binary}' is not installed`);

    return;
  }

  if (!available.includes(harness)) {
    return;
  }

  if (selected.length === 0) {
    writeLine(runtime.stdout, `No ${spec.label} plugins are selected for this profile`);

    return;
  }

  const blockedMarketplaces = new Set<string>();
  const blockedPlugins = new Set<string>();

  for (const planned of planHarness(harness, plugins, { update })) {
    if (
      planned.refresh === true &&
      ((planned.marketplace !== undefined && blockedMarketplaces.has(planned.marketplace)) ||
        (planned.plugin !== undefined && blockedPlugins.has(planned.plugin)))
    ) {
      continue;
    }

    writeLine(runtime.stdout, `${spec.label}: ${planned.command} ${planned.args.join(" ")}`);

    const result = runtime.run(planned.command, planned.args, {
      stdout: "capture",
      stderr: "capture",
    });

    if (result.status !== 0) {
      failures.push({
        diagnostic: sanitizeDiagnostic(`${result.stdout}\n${result.stderr}`),
        summary: `${spec.label}: ${planned.args.join(" ")} (exit ${result.status})`,
      });

      if (planned.plugin !== undefined) {
        blockedPlugins.add(planned.plugin);
      } else if (planned.marketplace !== undefined) {
        blockedMarketplaces.add(planned.marketplace);
      }
    }
  }
}

const AgyPluginList = Schema.Array(Schema.Struct({ name: Schema.String }));

function agyPluginSource(plugin: Plugin): string | undefined {
  if (GITHUB_MARKETPLACE.test(plugin.marketplace)) {
    return `https://github.com/${plugin.marketplace}`;
  }

  if (plugin.marketplace.startsWith("https://github.com/")) {
    return plugin.marketplace;
  }

  return isAbsolute(plugin.marketplace) &&
    statSync(plugin.marketplace, { throwIfNoEntry: false })?.isDirectory()
    ? plugin.marketplace
    : undefined;
}

function removeAgyPlugin(
  runtime: Runtime,
  plugin: Plugin,
  failures: Array<PluginFailure>,
): boolean {
  const args = ["plugin", "uninstall", plugin.name];
  writeLine(runtime.stdout, `Removing stale managed plugin: ${pluginRef(plugin)} from Antigravity`);
  const result = runtime.run("agy", args, { stdout: "capture", stderr: "capture" });

  if (result.status !== 0) {
    failures.push({
      diagnostic: sanitizeDiagnostic(`${result.stdout}\n${result.stderr}`),
      summary: `Antigravity: ${args.join(" ")} (exit ${result.status})`,
    });

    return false;
  }

  return true;
}

function syncAgyPlugins(
  runtime: Runtime,
  plugins: ReadonlyArray<Plugin>,
  failures: Array<PluginFailure>,
  update: boolean,
  replacements: ReadonlySet<string>,
): void {
  if (plugins.length === 0) {
    return;
  }

  if (!runtime.commandExists("agy")) {
    writeLine(runtime.stdout, "Skipping Antigravity plugins: 'agy' is not installed");

    return;
  }

  const listArgs = ["plugin", "list", "--json"];
  const listed = runtime.run("agy", listArgs, { stdout: "capture", stderr: "capture" });

  if (listed.status !== 0) {
    failures.push({
      diagnostic: sanitizeDiagnostic(`${listed.stdout}\n${listed.stderr}`),
      summary: `Antigravity: ${listArgs.join(" ")} (exit ${listed.status})`,
    });

    return;
  }

  const installed = new Set(
    decodeOrThrow(
      Schema.fromJsonString(AgyPluginList),
      listed.stdout,
      (detail) => `Antigravity: unexpected plugin list: ${detail}`,
    ).map((plugin) => plugin.name),
  );

  const selected = plugins.filter(
    (plugin) => update || replacements.has(plugin.name) || !installed.has(plugin.name),
  );

  for (const plugin of selected) {
    const source = agyPluginSource(plugin);

    if (source === undefined) {
      if (replacements.has(plugin.name)) {
        failures.push({
          summary: "Antigravity: cannot replace " + plugin.name,
          diagnostic: "unsupported marketplace source",
        });
        continue;
      }

      writeLine(
        runtime.stdout,
        `Skipping Antigravity plugin ${pluginRef(plugin)}: agy installs only GitHub or local directory sources`,
      );
      continue;
    }

    const args = ["plugin", "install", source];
    writeLine(runtime.stdout, `Antigravity: agy ${args.join(" ")}`);
    const result = runtime.run("agy", args, { stdout: "capture", stderr: "capture" });

    if (result.status !== 0) {
      failures.push({
        diagnostic: sanitizeDiagnostic(`${result.stdout}\n${result.stderr}`),
        summary: `Antigravity: ${args.join(" ")} (exit ${result.status})`,
      });
    }
  }
}

type PluginOptions = {
  profile?: string;
  update: boolean;
};

const USAGE = "Usage: ./agents/plugins.ts [--profile PROFILE] [--update]";

function apply(runtime: Runtime, options: PluginOptions): number {
  const scriptDir = import.meta.dirname;
  const repoDir = runtime.repoDir ?? resolve(scriptDir, "..");
  const profileName = resolveProfileName(runtime, scriptDir, options.profile);

  const model = readProfileModel(resolve(repoDir, "chezmoi/.chezmoidata/profiles.json"));
  const profile = requireProfile(model, profileName);
  const layered = readLayeredPlugins(repoDir, profileName, profile.agentLayers);

  writeLine(runtime.stdout, `Profile: ${profileName}`);
  writeLine(runtime.stdout, `Plugin layers: ${layered.layers.join(", ")}`);

  if (layered.localPath) {
    writeLine(runtime.stdout, `Local overlay: ${layered.localPath}`);
  }

  const available: Array<PluginHarness> = [
    ...HARNESSES.filter((harness) => runtime.commandExists(HARNESS_INFO[harness].binary)),
    ...(openCodeAvailable(runtime) ? (["opencode"] as const) : []),
    ...(grokBuildAvailable(runtime) ? (["grok-build"] as const) : []),
    ...(runtime.commandExists("agy") ? (["antigravity"] as const) : []),
  ];

  const plugins = layered.plugins;

  const pluginLockPath = managedLockLocation(runtime.env, "plugins");
  const previouslyManaged = readPluginLock(pluginLockPath);
  const overlay = guardOverlay(readOverlayOwnership(pluginLockPath), repoDir, layered.localNames);

  const keptOverlay = (previouslyManaged ?? []).filter((plugin) =>
    overlay.kept.has(pluginRef(plugin)),
  );

  const ownership = planOwnership({
    order: PLUGIN_HARNESSES,
    previous: (previouslyManaged ?? []).filter((plugin) => !keptOverlay.includes(plugin)),
    selected: plugins,
    available,
    keyOf: pluginRef,
  });

  const rulePlugins = withKept(plugins, keptOverlay);

  const slots = {
    "grok-build": nameSlots("grok-build", previouslyManaged ?? [], rulePlugins),
    antigravity: nameSlots("antigravity", previouslyManaged ?? [], rulePlugins),
  };

  const failures: Array<PluginFailure> = [];

  for (const harness of HARNESSES) {
    applyHarness(runtime, harness, plugins, available, failures, options.update);
  }

  if (available.includes("claude")) {
    syncClaudeRules(
      runtime,
      rulePlugins.filter((plugin) => plugin.harnesses.includes("claude")),
      failures,
    );
  }

  syncCodexRules(
    runtime,
    rulePlugins.filter((plugin) => plugin.harnesses.includes("codex")),
    failures,
  );

  syncGrokBuildPlugins(
    runtime,
    plugins.filter((plugin) => plugin.harnesses.includes("grok-build")),
    failures,
    options.update,
    slots["grok-build"].replacements,
  );
  syncAgyPlugins(
    runtime,
    plugins.filter((plugin) => plugin.harnesses.includes("antigravity")),
    failures,
    options.update,
    slots.antigravity.replacements,
  );
  writeAgentTrust(runtime);

  if (failures.length > 0) {
    return reportPluginFailures(runtime, failures);
  }

  if (available.includes("opencode")) {
    syncOpenCode(runtime, profileName, rulePlugins);
  }

  if (previouslyManaged === undefined) {
    if (available.length === 0) {
      writeLine(runtime.stdout, "No managed plugins lock found; skipping ownership initialization");
      writeLine(runtime.stdout, "Done.");

      return 0;
    }

    writeLine(
      runtime.stdout,
      "Initializing managed plugins lock without removing existing plugins",
    );
    writePluginLock(pluginLockPath, withKept(ownership.nextLock([]), keptOverlay), overlay.next);
    writeLine(runtime.stdout, "Done.");

    return 0;
  }

  const deferred = removeStalePlugins(runtime, ownership.removals, slots, available, failures);

  if (failures.length > 0) {
    return reportPluginFailures(runtime, failures);
  }

  writePluginLock(
    pluginLockPath,
    withKept(ownership.nextLock(deferred), keptOverlay),
    overlay.next,
  );
  writeLine(runtime.stdout, "Done.");

  return 0;
}

function reportPluginFailures(runtime: Runtime, failures: ReadonlyArray<PluginFailure>): 1 {
  return reportSyncFailures(runtime, failures, "Plugin sync", ["failure", "failures"], "plugin");
}

export function main(args: ReadonlyArray<string>, runtime: Runtime = createRuntime()): number {
  const parsed = parseSyncArgs(args, USAGE, true);

  if (parsed.kind === "help") {
    writeLine(runtime.stdout, USAGE);

    return 0;
  }

  if (parsed.kind === "error") {
    writeLine(runtime.stderr, parsed.message);

    return 2;
  }

  try {
    return withManagedLock(runtime.env, "plugins", () =>
      apply(runtime, { profile: parsed.profile, update: parsed.update }),
    );
  } catch (error) {
    writeLine(runtime.stderr, `Plugin sync failed: ${errorMessage(error)}`);

    return 1;
  }
}

const entrypoint = process.argv[1];

if (entrypoint !== undefined && resolve(entrypoint) === import.meta.filename) {
  runMain(
    Effect.sync(() => {
      process.exitCode = main(process.argv.slice(2));
    }),
  );
}
