import { homedir } from "node:os";
import { join } from "node:path";
import type { AgentLayer } from "../../profiles/model.ts";
import { composeLayers, isPersonalProfile } from "../harness.ts";
import { readLayers } from "../layers.ts";
import { readLocalOverlay } from "../local.ts";
import { MCP_HARNESSES, parseMcps, type LocalMcp, type Mcp } from "./entries.ts";

export { MCP_HARNESSES, type Mcp, type McpHarness, type McpOAuth } from "./entries.ts";

export function expandHeadersHelper(path: string, home: string | undefined): string {
  if (!path.startsWith("~/")) {
    return path;
  }

  if (home === undefined || home.length === 0) {
    throw new Error(`Cannot expand headers helper ${path}: HOME is not set`);
  }

  return join(home, path.slice(2));
}

export type McpLayer = AgentLayer | "local";

export function personalMcps(profile: string, home: string): Array<LocalMcp> {
  return isPersonalProfile(profile)
    ? [
        {
          name: "paper",
          command: [join(home, ".paper/bin/paper"), "mcp"],
          harnesses: MCP_HARNESSES,
        },
      ]
    : [];
}

export function readLayeredMcps(
  repoDir: string,
  profile: string,
  layers: ReadonlyArray<AgentLayer>,
  home = homedir(),
): {
  layers: ReadonlyArray<McpLayer>;
  mcps: Array<Mcp>;
  localPath?: string;
  localNames?: Array<string>;
} {
  if (layers.length === 0) {
    throw new Error(`Profile ${profile} does not manage MCPs`);
  }

  const { mcps: manifests } = readLayers(repoDir);
  manifests.get("personal")?.push(...personalMcps(profile, home));

  const selected: Array<McpLayer> = [...layers];
  const local = readLocalOverlay(repoDir);

  if (local?.document.mcps !== undefined) {
    manifests.set("local", parseMcps(local.document.mcps, local.path));
    selected.push("local");
  }

  const mcps = composeLayers(
    selected,
    manifests,
    (mcp) => mcp.name,
    (name) => `Invalid layered MCPs: ${name} is defined more than once`,
  );

  return selected.includes("local") && local
    ? {
        layers: selected,
        mcps,
        localPath: local.path,
        localNames: (manifests.get("local") ?? []).map((mcp) => mcp.name),
      }
    : { layers: selected, mcps };
}
