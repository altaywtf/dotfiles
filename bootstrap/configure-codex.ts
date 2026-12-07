#!/usr/bin/env node

import { NodeServices } from "@effect/platform-node";
import { Console, Effect } from "effect";
import { homedir } from "node:os";
import { join } from "node:path";
import { configureDefaults } from "../agents/codex/config.ts";
import type { CodexProjectRoot } from "../agents/codex/config.ts";
import { fail, runMain, toCliFailure } from "../lib/program.ts";

export function codexProjectRoots(
  home: string,
  env: NodeJS.ProcessEnv = process.env,
): Array<CodexProjectRoot> {
  return [
    { root: join(home, "projects") },
    { root: join(home, ".worktrees"), gitFiles: true },
    { root: join(env.CODEX_HOME || join(home, ".codex"), "worktrees"), gitFiles: true },
  ];
}

if (import.meta.main) {
  const program = Effect.gen(function* () {
    if (process.argv.length > 2) {
      return yield* fail("usage: configure-codex.ts");
    }

    const projectRoots = codexProjectRoots(homedir());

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
