#!/usr/bin/env node

import { resolve } from "node:path";
import { Effect, Schema } from "effect";
import { errorMessage } from "../lib/diagnostics.ts";
import { runMain, toCliFailure } from "../lib/program.ts";
import { readProfileModel, requireProfile } from "../profiles/model.ts";
import { ADAPTERS } from "./adapters/registry.ts";
import { parseSyncArgs, PLUGIN_HARNESSES, type Session } from "./harness.ts";
import { readLocalOverlay } from "./local.ts";
import { withSyncLock } from "./lock.ts";
import { syncMcps } from "./mcps.ts";
import { readLayeredMcps } from "./mcps/catalog.ts";
import { syncPlugins } from "./plugins.ts";
import { readLayeredPlugins } from "./plugins/catalog.ts";
import { createRuntime, resolveProfileName, writeLine, type Runtime } from "./runtime.ts";
import { syncToolSkills } from "./tool-skills.ts";

const USAGE = "Usage: ./agents/sync.ts [--profile PROFILE] [--update]";

const isEmpty = Schema.is(Schema.Tuple([]));

function sync(runtime: Runtime, expected: string | undefined, update: boolean): number {
  const repoDir = runtime.repoDir ?? resolve(import.meta.dirname, "..");
  const profile = resolveProfileName(runtime, import.meta.dirname, expected);
  const model = readProfileModel(resolve(repoDir, "profiles/profiles.json"));
  const { agentLayers } = requireProfile(model, profile);
  const plugins = readLayeredPlugins(repoDir, profile, agentLayers);
  const mcps = readLayeredMcps(repoDir, profile, agentLayers, runtime.env.HOME);
  const local = readLocalOverlay(repoDir);

  writeLine(runtime.stdout, `Profile: ${profile}`);
  writeLine(runtime.stdout, `Plugin layers: ${plugins.layers.join(", ")}`);
  writeLine(runtime.stdout, `MCP layers: ${mcps.layers.join(", ")}`);

  if (local?.document.skills !== undefined && !isEmpty(local.document.skills)) {
    writeLine(
      runtime.stderr,
      `Ignoring skills in ${local.path}: ship them in a plugin instead. Installed copies stay but no longer update.`,
    );
  }

  const session: Session = {
    runtime,
    repoDir,
    profile,
    update,
    available: PLUGIN_HARNESSES.filter((harness) => ADAPTERS[harness].available(runtime)),
  };

  let failed = false;

  for (const [name, stage] of [
    ["Skill", () => syncToolSkills(session)],
    ["Plugin", () => syncPlugins(session, plugins)],
    ["MCP", () => syncMcps(session, mcps)],
  ] as const) {
    try {
      failed = stage() !== 0 || failed;
    } catch (error) {
      failed = true;
      writeLine(runtime.stderr, `${name} sync failed: ${errorMessage(error)}`);
    }
  }

  writeLine(
    failed ? runtime.stderr : runtime.stdout,
    failed ? "Fix the reported failures, then rerun sync." : "Done.",
  );

  return failed ? 1 : 0;
}

export function main(args: ReadonlyArray<string>, runtime: Runtime = createRuntime()): number {
  const parsed = parseSyncArgs(args, USAGE, true);

  if (parsed.kind === "help") {
    writeLine(runtime.stdout, USAGE);

    return 0;
  }

  if (parsed.kind === "error") {
    writeLine(runtime.stderr, parsed.message);

    return 2;
  }

  try {
    return withSyncLock(runtime.env, parsed.profile, () =>
      sync(runtime, parsed.profile, parsed.update),
    );
  } catch (error) {
    writeLine(runtime.stderr, `Sync failed: ${errorMessage(error)}`);

    return toCliFailure(error).exitCode;
  }
}

const entrypoint = process.argv[1];

if (entrypoint !== undefined && resolve(entrypoint) === import.meta.filename) {
  runMain(
    Effect.sync(() => {
      process.exitCode = main(process.argv.slice(2));
    }),
  );
}
