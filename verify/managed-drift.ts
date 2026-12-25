import { Effect, FileSystem, Option } from "effect";
import { existsSync, lstatSync, readFileSync, readlinkSync } from "node:fs";
import { join, resolve } from "node:path";
import { openCodeCommand, openCodeConfig, openCodeRules } from "../agents/opencode.ts";
import { ownedRule, pluginRules } from "../agents/plugin-rules.ts";
import { readLayeredPlugins } from "../agents/plugins/catalog.ts";
import {
  claudeRuleLink,
  marketplacePluginRoot,
  readMarketplaces,
  ruleFolder,
} from "../agents/rule-links.ts";
import type { Runtime } from "../agents/runtime.ts";
import { chezmoiArgs } from "../bootstrap/managed-files.ts";
import { CommandRunner } from "../lib/command.ts";
import { fail, toCliFailure } from "../lib/program.ts";
import type { ProfileConfig } from "../profiles/model.ts";

type Target = { readonly repoRoot: string; readonly home: string; readonly profile: string };

const contents = (path: string) => (existsSync(path) ? readFileSync(path, "utf8") : undefined);

const changedFiles = Effect.fn("changedFiles")(function* (
  { repoRoot, home, profile }: Target,
  path: string,
) {
  const runner = yield* CommandRunner;

  const result = yield* runner.run(
    "/bin/sh",
    [
      "-c",
      'umask 022; exec chezmoi "$@"',
      "chezmoi",
      ...chezmoiArgs(repoRoot, home, profile),
      "status",
      "--path-style",
      "absolute",
    ],
    { env: { PATH: path } },
  );

  if (result.status !== 0) {
    return yield* fail(`chezmoi status exited ${result.status}: ${result.stderr.trim()}`);
  }

  return result.stdout
    .split("\n")
    .filter((line) => line.length > 3 && line[1] !== " ")
    .map((line) => line.slice(3));
});

const linkTarget = (path: string) =>
  lstatSync(path, { throwIfNoEntry: false })?.isSymbolicLink() ? readlinkSync(path) : undefined;

function changedRules(
  runtime: Runtime,
  { repoRoot, home, profile }: Target,
  layers: ProfileConfig["agentLayers"],
): Array<string> {
  const { plugins } = readLayeredPlugins(repoRoot, profile, layers);
  const marketplaces = readMarketplaces(home);
  const changed: Array<string> = [];
  const opencode = openCodeCommand(runtime) !== undefined;

  const openCodeSettings = join(openCodeConfig(runtime.env, home), "opencode.jsonc");

  let codexRules = false;

  for (const plugin of plugins) {
    const { name, marketplaceId, harnesses } = plugin;

    const checkout =
      marketplaces[marketplaceId]?.installLocation ??
      join(home, ".claude/plugins/marketplaces", marketplaceId);

    const root = marketplacePluginRoot(checkout, plugin);

    if (root === undefined || !existsSync(root)) {
      changed.push(root ?? join(checkout, ".claude-plugin/marketplace.json"));
      continue;
    }

    if (pluginRules(ruleFolder(root)).length === 0) {
      continue;
    }

    codexRules ||= harnesses.includes("codex");
    const link = claudeRuleLink(home, name);

    if (harnesses.includes("claude") && linkTarget(link) !== ruleFolder(root)) {
      changed.push(link);
    }

    if (
      opencode &&
      harnesses.includes("opencode") &&
      !contents(openCodeSettings)?.includes(JSON.stringify(openCodeRules(root)))
    ) {
      changed.push(openCodeSettings);
    }
  }

  if (codexRules && runtime.commandExists("codex")) {
    const path = join(resolve(runtime.env.CODEX_HOME || join(home, ".codex")), "AGENTS.md");

    if (!ownedRule(runtime, path).matches(contents(path))) {
      changed.push(path);
    }
  }

  return [...new Set(changed)];
}

export const checkManagedContents = Effect.fn("checkManagedContents")(function* (
  runtime: Runtime,
  target: Target,
  layers: ProfileConfig["agentLayers"],
) {
  const fs = yield* FileSystem.FileSystem;
  const files = yield* changedFiles(target, runtime.env.PATH ?? "");

  const rules = yield* Effect.try({
    try: () => changedRules(runtime, target, layers),
    catch: toCliFailure,
  });

  const broken: Array<string> = [];
  const edited: Array<string> = [];

  for (const [paths, repair, note] of [
    [files, "./dotfiles apply", "the next apply overwrites it"],
    [rules, "mise run agents:sync", "review it, then run mise run agents:sync"],
  ] as const) {
    for (const path of paths) {
      const info = yield* fs.stat(path).pipe(Effect.option);

      if (Option.isNone(info)) {
        broken.push(`missing ${path}; run ${repair}`);
      } else if (info.value.type === "File" && Number(info.value.size) === 0) {
        broken.push(`empty ${path}; remove it, then run ${repair}`);
      } else {
        edited.push(`${path} differs; ${note}`);
      }
    }
  }

  return { broken, edited };
});
