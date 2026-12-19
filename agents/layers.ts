import { join } from "node:path";
import { Record as Records } from "effect";
import type { AgentLayer } from "../profiles/model.ts";
import { ClosedStruct, decodeOrThrow, readJsonFile } from "./decode.ts";
import { LayerDocument } from "./local.ts";
import { parseMcps, type Mcp } from "./mcps/entries.ts";
import { parsePlugins, type Plugin } from "./plugins/entries.ts";
import { parseTrackedSkills, type Skill } from "./skills/entries.ts";

const sections = {
  developer: LayerDocument,
  workstation: LayerDocument,
  devbox: LayerDocument,
  personal: LayerDocument,
} satisfies Record<AgentLayer, typeof LayerDocument>;

const Catalog = ClosedStruct(sections, {
  notObject: "expected an object",
  unsupported: (keys) => `unsupported layers ${keys}`,
});

type Layer = AgentLayer | "local";

export function readLayers(repoDir: string) {
  const path = join(repoDir, "agents/layers.json");
  const label = `Invalid agent catalog at ${path}`;

  const catalog = decodeOrThrow(
    Catalog,
    readJsonFile(path, label),
    (detail) => `${label}: ${detail}`,
  );

  const plugins = new Map<Layer, Array<Plugin>>();
  const skills = new Map<Layer, ReadonlyArray<Skill>>();
  const mcps = new Map<Layer, Array<Mcp>>();

  for (const layer of Records.keys(sections)) {
    const {
      plugins: pluginEntries = [],
      skills: skillEntries = [],
      mcps: mcpEntries = [],
    } = catalog[layer];

    const location = `${path}:${layer}`;
    plugins.set(layer, parsePlugins(pluginEntries, `Invalid plugins manifest at ${location}`));
    skills.set(layer, parseTrackedSkills(skillEntries, location));
    mcps.set(layer, parseMcps(mcpEntries, location));
  }

  return { plugins, skills, mcps };
}
