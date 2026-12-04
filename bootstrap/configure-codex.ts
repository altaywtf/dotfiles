#!/usr/bin/env node

import { NodeServices } from "@effect/platform-node";
import { Console, Effect } from "effect";
import { homedir } from "node:os";
import { join } from "node:path";
import { configureDefaults } from "../agents/codex/config.ts";
import type { CodexProjectRoot } from "../agents/codex/config.ts";
import { fail, runMain, toCliFailure } from "../lib/program.ts";
import { profileModelFile, resolveProfile } from "../profiles/current.ts";
import { readProfileModelEffect, requireProfile } from "../profiles/model.ts";

export function codexProjectRoots(
  home: string,
  projectRoots: boolean,
  env: NodeJS.ProcessEnv = process.env,
): Array<CodexProjectRoot> {
  if (!projectRoots) {
    return [];
  }

  return [
    { root: join(home, "projects") },
    { root: join(home, ".worktrees"), gitFiles: true },
    { root: join(env.CODEX_HOME || join(home, ".codex"), "worktrees"), gitFiles: true },
  ];
}

if (import.meta.main) {
  const program = Effect.gen(function* () {
    const args = process.argv.slice(2);
    const profileIndex = args.indexOf("--profile");

    if (args.length > 2 || (args.length > 0 && (profileIndex !== 0 || !args[1]))) {
      return yield* fail("usage: configure-codex.ts [--profile PROFILE]");
    }

    const profile = yield* resolveProfile(profileIndex === 0 ? args[1] : undefined);
    const model = yield* readProfileModelEffect(profileModelFile());

    const projectRoots = codexProjectRoots(
      homedir(),
      requireProfile(model, profile).options["project-roots"],
    );

    const { configPath, restricted } = yield* Effect.tryPromise({
      try: () => configureDefaults(projectRoots),
      catch: toCliFailure,
    });

    yield* Console.log(`configured Codex defaults in ${configPath}`);

    for (const path of restricted) {
      yield* Console.log(`restricted Codex state: ${path}`);
    }
  });

  runMain(program.pipe(Effect.provide(NodeServices.layer)));
}
