import { Schema } from "effect";
import { ADAPTERS } from "./adapters/registry.ts";
import { decodeOr, decodeOrThrow } from "./decode.ts";
import {
  type Harness,
  HARNESSES,
  PLUGIN_HARNESSES,
  type PluginHarness,
  runHarness,
  SafeName,
  type Session,
  type SyncFailure,
} from "./harness.ts";
import { type Category, type Ledger, mergeLockEntries, syncOwned } from "./ownership.ts";
import type { readLayeredPlugins } from "./plugins/catalog.ts";
import { MarketplaceSource, Plugin, pluginRef } from "./plugins/entries.ts";
import { writeLine } from "./runtime.ts";

const LockedPluginIdentity = Schema.Struct({
  marketplace: MarketplaceSource,
  marketplaceId: SafeName,
  name: SafeName,
  harnesses: Schema.Json,
});

const category: Category<PluginHarness, Plugin> = {
  kind: "plugins",
  noun: "plugin",
  order: PLUGIN_HARNESSES,
  keyOf: pluginRef,
  decode(value, label) {
    const { name } = decodeOr(
      LockedPluginIdentity,
      value,
      `${label}: expected explicit marketplace, marketplaceId, name, and harnesses`,
    );

    return decodeOrThrow(Plugin, value, (detail) => `${label}: ${name} ${detail}`);
  },
  uninstall: ({ plugins }, plugin) => plugins.uninstall(plugin),
  alreadyUninstalled: ({ plugins }, output) => plugins.alreadyUninstalled?.(output) ?? false,
};

function installPlugins(
  { runtime, available, update }: Session,
  harness: Harness,
  plugins: ReadonlyArray<Plugin>,
  { failures, begin, previous }: Ledger<Plugin>,
): void {
  const { label, cli } = ADAPTERS[harness];

  if (!available.includes(harness)) {
    writeLine(runtime.stdout, `Skipping ${label} plugins: '${cli.binary}' is not installed`);

    return;
  }

  if (plugins.length === 0) {
    writeLine(runtime.stdout, `No ${label} plugins are selected for this profile`);

    return;
  }

  const run = (args: ReadonlyArray<string>) =>
    runHarness(runtime, label, cli.binary, args, failures);

  const failedMarketplaces = new Set<string>();
  const failedPlugins = new Set<Plugin>();
  let inventory: Set<string> | undefined;

  const presence = (plugin: Plugin) => {
    if (!inventory) {
      const listed = runtime.run(cli.binary, ["plugin", "list", "--json"], {
        stdout: "capture",
        stderr: "capture",
      });

      inventory = listed.status === 0 ? cli.plugins.installed(listed.stdout) : undefined;
    }

    if (!inventory) {
      return "unknown";
    }

    return inventory.has(pluginRef(plugin)) ? "present" : "absent";
  };

  const added = new Set<string>();

  for (const plugin of plugins) {
    if (added.has(plugin.marketplace)) {
      continue;
    }

    added.add(plugin.marketplace);
    const upgrade = update ? cli.plugins.upgradeMarketplace?.(plugin) : undefined;

    if (!run(cli.plugins.addMarketplace(plugin)) || (upgrade && !run(upgrade))) {
      failedMarketplaces.add(plugin.marketplace);
    }
  }

  for (const plugin of plugins) {
    const confirm = begin({ ...plugin, harnesses: [harness] }, () => presence(plugin));

    if (run(cli.plugins.install(plugin))) {
      confirm?.();
    } else {
      failedPlugins.add(plugin);

      const old = previous.find(
        (p) =>
          p.name === plugin.name &&
          p.marketplace === plugin.marketplace &&
          p.marketplaceId !== plugin.marketplaceId &&
          p.harnesses.includes(harness),
      );

      if (old) {
        writeLine(
          runtime.stderr,
          `${label}: marketplace ID changed from ${old.marketplaceId} to ${plugin.marketplaceId}. Check ${cli.binary} plugin marketplace list and follow docs/agents.md#marketplace-renames before retrying.`,
        );
      }
    }
  }

  if (update && cli.plugins.update) {
    for (const plugin of plugins) {
      if (!failedMarketplaces.has(plugin.marketplace) && !failedPlugins.has(plugin)) {
        run(cli.plugins.update(plugin));
      }
    }
  }
}

function syncRules(
  { runtime, profile, available }: Session,
  plugins: ReadonlyArray<Plugin>,
  failures: Array<SyncFailure>,
): void {
  for (const harness of available) {
    ADAPTERS[harness].syncRules({
      runtime,
      profile,
      failures,
      plugins: plugins.filter((plugin) => plugin.harnesses.includes(harness)),
    });
  }
}

export function syncPlugins(
  session: Session,
  { plugins, localNames }: ReturnType<typeof readLayeredPlugins>,
): number {
  return syncOwned(session, category, { entries: plugins, localNames }, (ledger) => {
    for (const harness of HARNESSES) {
      const selected = plugins.filter((plugin) => plugin.harnesses.includes(harness));
      installPlugins(session, harness, selected, ledger);
    }

    syncRules(
      session,
      mergeLockEntries(PLUGIN_HARNESSES, plugins, ledger.retained, pluginRef),
      ledger.failures,
    );
  });
}
