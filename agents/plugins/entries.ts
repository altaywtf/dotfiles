import { isAbsolute } from "node:path";
import { Schema } from "effect";
import { decodeOr, decodeOrThrow } from "../decode.ts";
import { PluginManifestHarnesses, PluginLockedHarnesses, SafeName, safeName } from "../harness.ts";

export const GITHUB_MARKETPLACE = /^[A-Za-z0-9][A-Za-z0-9._-]*\/[A-Za-z0-9][A-Za-z0-9._-]*$/;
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

export const MarketplaceSource = Schema.String.check(Schema.makeFilter(isMarketplaceSource));

const MarketplaceId = safeName("marketplaceId must be a safe name");

const PluginIdentity = Schema.Struct({ marketplace: MarketplaceSource, name: SafeName });

const PluginEntry = Schema.Struct({
  marketplace: MarketplaceSource,
  name: SafeName,
  marketplaceId: Schema.optionalKey(MarketplaceId),
  harnesses: PluginManifestHarnesses,
});

export const Plugin = Schema.Struct({
  marketplace: MarketplaceSource,
  marketplaceId: SafeName,
  name: SafeName,
  harnesses: PluginLockedHarnesses,
});

export type Plugin = typeof Plugin.Type;

export function pluginRef(plugin: Plugin): string {
  return `${plugin.name}@${plugin.marketplaceId}`;
}

function readPlugin(value: Schema.Json, context: string): Plugin {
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

export function parsePlugins(value: Schema.Json, context: string): Array<Plugin> {
  const entries = decodeOr(
    Schema.Array(Schema.Json),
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
