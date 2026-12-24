#!/usr/bin/env node

import { resolve } from "node:path";
import { Effect, Schema } from "effect";
import { errorMessage, sanitizeDiagnostic } from "../lib/diagnostics.ts";
import { runMain, toCliFailure } from "../lib/program.ts";
import { parseSyncArgs } from "./harness.ts";
import { readLocalOverlay } from "./local.ts";
import { withManagedLock } from "./lock.ts";
import { createRuntime, resolveProfileName, writeLine, type Runtime } from "./runtime.ts";

const USAGE = "Usage: ./agents/sync.ts [--profile PROFILE] [--update]";

const isEmpty = Schema.is(Schema.Tuple([]));

const targets = [
  { target: "claude", readers: ["claude"] },
  { target: "codex", readers: ["codex", "opencode"] },
];

function sync(runtime: Runtime, profile: string | undefined): number {
  resolveProfileName(runtime, import.meta.dirname, profile);
  const local = readLocalOverlay(runtime.repoDir ?? resolve(import.meta.dirname, ".."));

  if (local?.document.skills !== undefined && !isEmpty(local.document.skills)) {
    writeLine(
      runtime.stderr,
      `Ignoring skills in ${local.path}: ship them in a plugin instead. Installed copies stay but no longer update.`,
    );
  }

  if (runtime.commandExists("recall")) {
    for (const { target, readers } of targets) {
      if (!readers.some((reader) => runtime.commandExists(reader))) {
        continue;
      }

      const result = runtime.run("recall", ["skill", target, "--install"], {
        stdout: "capture",
        stderr: "capture",
      });

      if (result.status !== 0) {
        writeLine(
          runtime.stderr,
          `recall skill ${target} --install failed (exit ${result.status}):`,
        );
        writeLine(runtime.stderr, sanitizeDiagnostic(`${result.stdout}\n${result.stderr}`));

        return 1;
      }
    }
  }

  writeLine(runtime.stdout, "Tool skills: done.");

  return 0;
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
    return withManagedLock(runtime.env, "skills", parsed.profile, () =>
      sync(runtime, parsed.profile),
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
