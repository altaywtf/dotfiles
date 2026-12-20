import { join } from "node:path";
import { Record as Records, type Schema } from "effect";
import type { AgentLayer } from "../profiles/model.ts";
import { ClosedStruct, decodeOrThrow, readJsonFile } from "./decode.ts";
import { LayerDocument, readLocalOverlay } from "./local.ts";
import { parseMcps, type Mcp } from "./mcps/entries.ts";
import { parsePlugins, type Plugin } from "./plugins/entries.ts";
import { parseTrackedSkills, type Skill } from "./skills/entries.ts";

const sections = {
  base: LayerDocument,
  workstation: LayerDocument,
  devbox: LayerDocument,
  personal: LayerDocument,
} satisfies Record<AgentLayer, typeof LayerDocument>;

const Catalog = ClosedStruct(sections, {
  notObject: "expected an object",
  unsupported: (keys) => `unsupported layers ${keys}`,
});

type Entry = { plugins: Plugin; skills: Skill; mcps: Mcp };

type Section = { [K in keyof Entry]: ReadonlyArray<Entry[K]> };

function readLayers(repoDir: string) {
  const path = join(repoDir, "agents/layers.json");
  const label = `Invalid agent catalog at ${path}`;

  const catalog = decodeOrThrow(Catalog, readJsonFile(path, label), (detail, section) =>
    [label, section, detail].filter(Boolean).join(": "),
  );

  return Records.map(catalog, ({ plugins = [], skills = [], mcps = [] }, layer): Section => {
    const location = `${path}:${layer}`;

    return {
      plugins: parsePlugins(plugins, `Invalid plugins manifest at ${location}.plugins`),
      skills: parseTrackedSkills(skills, `${location}.skills`),
      mcps: parseMcps(mcps, `${location}.mcps`),
    };
  });
}

export function readCategory<K extends keyof Entry>(
  repoDir: string,
  layers: ReadonlyArray<AgentLayer>,
  category: K,
  policy: {
    parseLocal: (value: Schema.Json, path: string) => ReadonlyArray<Entry[K]>;
    keyOf: (entry: Entry[K]) => string;
    conflict: (key: string, entries: ReadonlyArray<Entry[K]>) => string;
    personal?: ReadonlyArray<Entry[K]>;
  },
) {
  const catalog = readLayers(repoDir);
  const selected: Array<AgentLayer | "local"> = [...layers];
  const candidates: Array<Entry[K]> = [];

  for (const layer of layers) {
    candidates.push(...catalog[layer][category]);

    if (layer === "personal" && policy.personal) {
      candidates.push(...policy.personal);
    }
  }

  const local = readLocalOverlay(repoDir);
  const value = local?.document[category];
  const overlay = local && value !== undefined ? policy.parseLocal(value, local.path) : undefined;

  if (overlay !== undefined) {
    selected.push("local");
    candidates.push(...overlay);
  }

  const seen = new Map<string, string>();
  const entries: Array<Entry[K]> = [];

  for (const entry of candidates) {
    const key = policy.keyOf(entry);
    const serialized = JSON.stringify(entry);
    const previous = seen.get(key);

    if (previous === serialized) {
      continue;
    }

    if (previous !== undefined) {
      throw new Error(policy.conflict(key, candidates));
    }

    seen.set(key, serialized);
    entries.push(entry);
  }

  if (!local) {
    return { entries, layers: selected };
  }

  if (overlay === undefined) {
    return { entries, layers: selected, localNames: "preserve" as const };
  }

  return {
    entries,
    layers: selected,
    localPath: local.path,
    localNames: overlay.map(policy.keyOf),
  };
}
