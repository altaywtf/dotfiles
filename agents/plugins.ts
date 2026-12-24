#!/usr/bin/env node

import { isAbsolute, resolve } from "node:path";
import { Effect, Option, Schema } from "effect";
import { installs } from "./recovery.ts";

import { errorMessage, sanitizeDiagnostic } from "../lib/diagnostics.ts";
import { runMain, toCliFailure } from "../lib/program.ts";
import { readProfileModel, requireProfile } from "../profiles/model.ts";
import type { AgentLayer } from "../profiles/model.ts";
import { decodeOr, decodeOrThrow } from "./decode.ts";
import { HARNESS_INFO, HARNESSES, parseSyncArgs, PLUGIN_HARNESSES, SafeName } from "./harness.ts";
import { openCodeCommand, syncOpenCode } from "./opencode.ts";
import { syncClaudeRules } from "./rule-links.ts";
import { syncCodexRules } from "./codex-rules.ts";
import type { Harness, PluginHarness, SyncFailure } from "./harness.ts";
import { readCategory } from "./layers.ts";
import { reconcile, mergeLockEntries } from "./ownership.ts";
import {
  managedLockLocation,
  readLockFile,
  readOverlayOwnership,
  withManagedLock,
  writeLockFile,
} from "./lock.ts";
import type { OverlayOwnership } from "./lock.ts";
import { createRuntime, resolveProfileName, writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";
import { MarketplaceSource, Plugin, parsePlugins, pluginRef } from "./plugins/entries.ts";

export { type Plugin, pluginRef } from "./plugins/entries.ts";

export { PLUGIN_HARNESSES } from "./harness.ts";

const LockedPluginIdentity = Schema.Struct({
  marketplace: MarketplaceSource,
  marketplaceId: SafeName,
  name: SafeName,
  harnesses: Schema.Json,
});

const PluginLockDocument = Schema.Struct({
  version: Schema.Literal(1),
  plugins: Schema.Array(Schema.Json),
});

type PlannedCommand = {
  install?: Plugin;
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

export function readLayeredPlugins(
  repoDir: string,
  profile: string,
  layers: ReadonlyArray<AgentLayer>,
) {
  if (layers.length === 0) {
    throw new Error(`Profile ${profile} does not manage agent plugins`);
  }

  const { entries: plugins, ...selection } = readCategory(repoDir, layers, "plugins", {
    parseLocal: (value, path) => parsePlugins(value, `Invalid local agent overlay at ${path}`),
    keyOf: pluginRef,
    conflict: (ref) => `Invalid layered plugins: ${ref} is defined more than once`,
  });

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

  return { ...selection, plugins };
}

type PluginLock = {
  version: 1;
  plugins: Array<Plugin>;
  overlays?: OverlayOwnership;
};

function readLockedPlugin(value: Schema.Json, lockPath: string): Plugin {
  const label = `Invalid managed plugins lock at ${lockPath}`;

  const { name } = decodeOr(
    LockedPluginIdentity,
    value,
    `${label}: expected explicit marketplace, marketplaceId, name, and harnesses`,
  );

  return decodeOrThrow(Plugin, value, (detail) => `${label}: ${name} ${detail}`);
}

function readPluginLock(lockPath: string): Pick<PluginLock, "plugins"> | undefined {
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

  return { plugins: plugins.filter((plugin) => plugin.harnesses.length > 0) };
}

function writePluginLock(
  lockPath: string,
  plugins: ReadonlyArray<Plugin>,
  overlays: OverlayOwnership | undefined,
): void {
  const lock: PluginLock = {
    version: 1,
    plugins: [...plugins],
    overlays,
  };

  writeLockFile(lockPath, lock);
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

function removeStalePlugins(
  runtime: Runtime,
  stale: ReadonlyArray<Plugin>,
  available: ReadonlyArray<PluginHarness>,
  failures: Array<PluginFailure>,
  journal: PluginInstalls,
): Array<Plugin> {
  const leftover: Array<Plugin> = [];

  for (const plugin of stale) {
    const leftoverHarnesses: Array<PluginHarness> = [];

    for (const harness of plugin.harnesses) {
      if (harness === "opencode") {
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
        continue;
      }

      journal.removed({ ...plugin, harnesses: [harness] });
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
      install: plugin,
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

const ClaudeList = Schema.Array(Schema.Struct({ id: Schema.String }));

const CodexList = Schema.Struct({
  installed: Schema.Array(Schema.Struct({ name: Schema.String, marketplaceName: Schema.String })),
});

function installedRefs(runtime: Runtime, harness: Harness) {
  const listed = runtime.run(harness, ["plugin", "list", "--json"], {
    stdout: "capture",
    stderr: "capture",
  });

  if (listed.status !== 0) {
    return undefined;
  }

  if (harness === "claude") {
    const rows = Schema.decodeOption(Schema.fromJsonString(ClaudeList))(listed.stdout);

    return Option.isSome(rows) ? new Set(rows.value.map((row) => row.id)) : undefined;
  }

  const rows = Schema.decodeOption(Schema.fromJsonString(CodexList))(listed.stdout);

  return Option.isSome(rows)
    ? new Set(rows.value.installed.map((row) => `${row.name}@${row.marketplaceName}`))
    : undefined;
}

type PluginInstalls = ReturnType<typeof installs<Plugin>>;

function applyHarness(
  runtime: Runtime,
  harness: Harness,
  plugins: ReadonlyArray<Plugin>,
  available: ReadonlyArray<PluginHarness>,
  failures: Array<PluginFailure>,
  update: boolean,
  journal: PluginInstalls,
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
  let inventory: Set<string> | undefined;

  for (const planned of planHarness(harness, plugins, { update })) {
    if (
      planned.refresh === true &&
      ((planned.marketplace !== undefined && blockedMarketplaces.has(planned.marketplace)) ||
        (planned.plugin !== undefined && blockedPlugins.has(planned.plugin)))
    ) {
      continue;
    }

    writeLine(runtime.stdout, `${spec.label}: ${planned.command} ${planned.args.join(" ")}`);

    const plugin = planned.install;

    const confirm =
      plugin &&
      journal.begin({ ...plugin, harnesses: [harness] }, () => {
        inventory ??= installedRefs(runtime, harness);

        if (!inventory) {
          return "unknown";
        }

        return inventory.has(pluginRef(plugin)) ? "present" : "absent";
      });

    const result = runtime.run(planned.command, planned.args, {
      stdout: "capture",
      stderr: "capture",
    });

    if (result.status === 0) {
      confirm?.();
    } else {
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

type PluginOptions = {
  profile?: string;
  update: boolean;
};

const USAGE = "Usage: ./agents/plugins.ts [--profile PROFILE] [--update]";

function apply(runtime: Runtime, options: PluginOptions): number {
  const scriptDir = import.meta.dirname;
  const repoDir = runtime.repoDir ?? resolve(scriptDir, "..");
  const profileName = resolveProfileName(runtime, scriptDir, options.profile);

  const model = readProfileModel(resolve(repoDir, "profiles/profiles.json"));
  const profile = requireProfile(model, profileName);
  const layered = readLayeredPlugins(repoDir, profileName, profile.agentLayers);

  writeLine(runtime.stdout, `Profile: ${profileName}`);
  writeLine(runtime.stdout, `Plugin layers: ${layered.layers.join(", ")}`);

  if (layered.localPath) {
    writeLine(runtime.stdout, `Local overlay: ${layered.localPath}`);
  }

  const available: Array<PluginHarness> = [
    ...HARNESSES.filter((harness) => runtime.commandExists(HARNESS_INFO[harness].binary)),
    ...(openCodeCommand(runtime) ? (["opencode"] as const) : []),
  ];

  const plugins = layered.plugins;

  const pluginLockPath = managedLockLocation(runtime.env, "plugins");
  const lock = readPluginLock(pluginLockPath);

  const overlays = readOverlayOwnership(pluginLockPath);

  const journal = installs<Plugin>(
    runtime,
    pluginLockPath,
    (value) => readLockedPlugin(value, pluginLockPath),
    (plugin) => `${pluginRef(plugin)}:${plugin.harnesses.join(",")}`,
    (plugin) =>
      plugin.harnesses.length === 0 ||
      Boolean(
        lock?.plugins.some(
          (old) =>
            pluginRef(old) === pluginRef(plugin) &&
            plugin.harnesses.every((h) => old.harnesses.includes(h)),
        ),
      ),
    { repoDir, names: layered.localNames, name: pluginRef, previous: overlays },
  );

  const previouslyManaged = journal.recovered.length
    ? mergeLockEntries(PLUGIN_HARNESSES, lock?.plugins ?? [], journal.recovered, pluginRef)
    : lock?.plugins;

  const { overlay } = journal;

  const keptOverlay = (previouslyManaged ?? []).filter((plugin) =>
    overlay.kept.has(pluginRef(plugin)),
  );

  const rulePlugins = mergeLockEntries(PLUGIN_HARNESSES, plugins, keptOverlay, pluginRef);

  return reconcile<PluginHarness, Plugin>(runtime, {
    kind: "plugins",
    order: PLUGIN_HARNESSES,
    previous: previouslyManaged,
    selected: plugins,
    available,
    keyOf: pluginRef,
    kept: overlay.kept,
    apply(failures) {
      if (options.update && previouslyManaged?.length) {
        const skipped: Array<SyncFailure> = [];

        if (available.includes("claude")) {
          syncClaudeRules(
            runtime,
            previouslyManaged.filter((plugin) => plugin.harnesses.includes("claude")),
            skipped,
            "adopt",
          );
        }

        syncCodexRules(
          runtime,
          previouslyManaged.filter((plugin) => plugin.harnesses.includes("codex")),
          skipped,
          "adopt",
        );

        if (available.includes("opencode")) {
          try {
            syncOpenCode(runtime, profileName, previouslyManaged, "adopt");
          } catch (error) {
            skipped.push({ summary: "OpenCode rules", diagnostic: errorMessage(error) });
          }
        }

        for (const failure of skipped) {
          writeLine(
            runtime.stderr,
            `Could not verify existing ${failure.summary} before update: ${failure.diagnostic}; review retained files after sync`,
          );
        }
      }

      for (const harness of HARNESSES) {
        applyHarness(runtime, harness, plugins, available, failures, options.update, journal);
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

      if (available.includes("opencode")) {
        try {
          syncOpenCode(runtime, profileName, rulePlugins);
        } catch (error) {
          failures.push({ summary: "OpenCode sync", diagnostic: errorMessage(error) });
        }
      }
    },
    remove: (stale, failures) => removeStalePlugins(runtime, stale, available, failures, journal),
    commit(next) {
      writePluginLock(pluginLockPath, next, overlay.next);
      journal.finish();
    },
  });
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
    return withManagedLock(runtime.env, "plugins", parsed.profile, () =>
      apply(runtime, { profile: parsed.profile, update: parsed.update }),
    );
  } catch (error) {
    writeLine(runtime.stderr, `Plugin sync failed: ${errorMessage(error)}`);

    return toCliFailure(error).exitCode;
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
