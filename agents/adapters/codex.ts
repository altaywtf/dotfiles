import { isAbsolute } from "node:path";
import { Option, Schema } from "effect";
import { syncCodexRules } from "../codex-rules.ts";
import { pluginRef } from "../plugins/entries.ts";
import { transportMatches, type CliAdapter } from "./adapter.ts";
import { codexCallbackUrl, codexOAuthMatches } from "./codex-config.ts";

const PluginList = Schema.fromJsonString(
  Schema.Struct({
    installed: Schema.Array(Schema.Struct({ name: Schema.String, marketplaceName: Schema.String })),
  }),
);

export const codex: CliAdapter = {
  label: "Codex",
  available: (runtime) => runtime.commandExists("codex"),
  syncRules: ({ runtime, plugins, failures }) => syncCodexRules(runtime, plugins, failures),
  adoptRules: ({ runtime, plugins, failures }) =>
    syncCodexRules(runtime, plugins, failures, "adopt"),
  cli: {
    binary: "codex",
    plugins: {
      addMarketplace: (plugin) => ["plugin", "marketplace", "add", plugin.marketplace],
      upgradeMarketplace: (plugin) =>
        isAbsolute(plugin.marketplace)
          ? undefined
          : ["plugin", "marketplace", "upgrade", plugin.marketplaceId],
      install: (plugin) => ["plugin", "add", pluginRef(plugin)],
      uninstall: (plugin) => ["plugin", "remove", pluginRef(plugin)],
      installed: (list) =>
        Schema.decodeOption(PluginList)(list).pipe(
          Option.map(
            ({ installed }) =>
              new Set(installed.map((row) => `${row.name}@${row.marketplaceName}`)),
          ),
          Option.getOrUndefined,
        ),
    },
    mcps: {
      addOverwrites: true,
      matches: (env, mcp, output) =>
        transportMatches(output, mcp, { url: "url", command: "command", args: "args" }) &&
        codexOAuthMatches(env, mcp.name, mcp.oauth),
      add(_env, mcp) {
        if ("command" in mcp) {
          return ["mcp", "add", mcp.name, "--", ...mcp.command];
        }

        if (mcp.oauth === undefined) {
          return ["mcp", "add", mcp.name, "--url", mcp.url];
        }

        return [
          "mcp",
          "add",
          "-c",
          `mcp_oauth_callback_url=${JSON.stringify(codexCallbackUrl(mcp.oauth))}`,
          mcp.name,
          "--url",
          mcp.url,
          "--oauth-client-id",
          mcp.oauth.clientId,
        ];
      },
      remove: (name) => ["mcp", "remove", name],
      login: (name) => `codex mcp login ${name}`,
    },
  },
};
