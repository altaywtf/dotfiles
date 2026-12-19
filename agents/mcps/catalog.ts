import { homedir } from "node:os";
import { existsSync } from "node:fs";
import { join } from "node:path";
import type { AgentLayer } from "../../profiles/model.ts";
import { isPersonalProfile } from "../harness.ts";
import { readCategory } from "../layers.ts";
import { MCP_HARNESSES, parseMcps, type LocalMcp } from "./entries.ts";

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

export function personalMcps(profile: string, home: string): Array<LocalMcp> {
  return isPersonalProfile(profile) &&
    (profile !== "base personal" || existsSync(join(home, ".paper/bin/paper")))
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
) {
  if (layers.length === 0) {
    throw new Error(`Profile ${profile} does not manage MCPs`);
  }

  const { entries: mcps, ...selection } = readCategory(repoDir, layers, "mcps", {
    parseLocal: parseMcps,
    personal: personalMcps(profile, home),
    keyOf: (mcp) => mcp.name,
    conflict: (name) => `Invalid layered MCPs: ${name} is defined more than once`,
  });

  return { ...selection, mcps };
}
