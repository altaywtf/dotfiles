import { Option, Schema } from "effect";
import { expandHeadersHelper } from "../mcps/catalog.ts";
import type { Mcp } from "../mcps/entries.ts";
import { pluginRef } from "../plugins/entries.ts";
import { syncClaudeRules } from "../rule-links.ts";
import { transportMatches, type CliAdapter } from "./adapter.ts";
import { claudeAuthMatches } from "./claude-config.ts";

const PluginList = Schema.fromJsonString(Schema.Array(Schema.Struct({ id: Schema.String })));

const headersHelper = (env: NodeJS.ProcessEnv, mcp: Mcp) =>
  mcp.headersHelper === undefined ? undefined : expandHeadersHelper(mcp.headersHelper, env.HOME);

export const claude: CliAdapter = {
  label: "Claude Code",
  available: (runtime) => runtime.commandExists("claude"),
  syncRules: ({ runtime, plugins, failures, mode }) =>
    syncClaudeRules(runtime, plugins, failures, mode),
  cli: {
    binary: "claude",
    plugins: {
      addMarketplace: (plugin) => ["plugin", "marketplace", "add", plugin.marketplace],
      install: (plugin) => ["plugin", "install", pluginRef(plugin)],
      update: (plugin) => ["plugin", "update", pluginRef(plugin), "-y"],
      uninstall: (plugin) => ["plugin", "uninstall", "-y", pluginRef(plugin)],
      alreadyUninstalled: (output) =>
        /not found in installed plugins|is not installed in user scope/.test(output),
      installed: (list) =>
        Schema.decodeOption(PluginList)(list).pipe(
          Option.map((rows) => new Set(rows.map((row) => row.id))),
          Option.getOrUndefined,
        ),
    },
    mcps: {
      addOverwrites: false,
      matches: (env, mcp, output) =>
        transportMatches(output, mcp, { url: "URL", command: "Command", args: "Args" }) &&
        claudeAuthMatches(env, mcp.name, headersHelper(env, mcp), mcp.oauth),
      add(env, mcp) {
        if ("command" in mcp) {
          return ["mcp", "add", "-s", "user", mcp.name, "--", ...mcp.command];
        }

        const helper = headersHelper(env, mcp);

        if (helper === undefined && mcp.oauth === undefined) {
          return ["mcp", "add", "-t", "http", "-s", "user", mcp.name, mcp.url];
        }

        const config = JSON.stringify({
          type: "http",
          url: mcp.url,
          headersHelper: helper,
          oauth: mcp.oauth,
        });

        return ["mcp", "add-json", "-s", "user", mcp.name, config];
      },
      remove: (name) => ["mcp", "remove", "-s", "user", name],
    },
  },
};
