import type { SyncFailure } from "../harness.ts";
import type { Mcp } from "../mcps/entries.ts";
import type { Plugin } from "../plugins/entries.ts";
import type { Runtime } from "../runtime.ts";

type PluginCommands = {
  addMarketplace: (plugin: Plugin) => Array<string>;
  upgradeMarketplace?: (plugin: Plugin) => Array<string> | undefined;
  install: (plugin: Plugin) => Array<string>;
  update?: (plugin: Plugin) => Array<string>;
  uninstall: (plugin: Plugin) => Array<string>;
  alreadyUninstalled?: (output: string) => boolean;
  installed: (list: string) => Set<string> | undefined;
};

type McpCommands = {
  matches: (env: NodeJS.ProcessEnv, mcp: Mcp, output: string) => boolean;
  add: (env: NodeJS.ProcessEnv, mcp: Mcp) => Array<string>;
  remove: (name: string) => Array<string>;
  addOverwrites: boolean;
  login?: (name: string) => string;
};

type RuleSync = {
  runtime: Runtime;
  profile: string;
  plugins: ReadonlyArray<Plugin>;
  failures: Array<SyncFailure>;
};

export type Adapter = {
  label: string;
  available: (runtime: Runtime) => boolean;
  syncRules: (request: RuleSync) => void;
  adoptRules?: (request: RuleSync) => void;
  cli?: { binary: string; plugins: PluginCommands; mcps: McpCommands };
};

export type CliAdapter = Adapter & Required<Pick<Adapter, "cli">>;

export function transportMatches(
  output: string,
  mcp: Mcp,
  fields: { url: string; command: string; args: string },
): boolean {
  if (!("command" in mcp)) {
    return output.includes(`${fields.url}: ${mcp.url}\n`);
  }

  const [command, ...args] = mcp.command;
  const lines = new Set(output.split("\n").map((line) => line.trim()));

  return (
    lines.has(`${fields.command}: ${command}`) && lines.has(`${fields.args}: ${args.join(" ")}`)
  );
}
