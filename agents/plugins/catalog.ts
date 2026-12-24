import type { AgentLayer } from "../../profiles/model.ts";
import { readCategory } from "../layers.ts";
import { parsePlugins, pluginRef } from "./entries.ts";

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
