#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Console, Effect, FileSystem, Layer, Option, Schema } from "effect";
import { join, resolve } from "node:path";
import { validateLocalAgentFragments } from "../agents/local-fragments.ts";
import { linkAgentSource, prepareAgentSource } from "../agents/agent-source.ts";
import { backupPreexistingTargets } from "./managed-files.ts";
import type { ChezmoiContext } from "./managed-files.ts";
import { convergeUserManager } from "./linux/user-manager.ts";
import { CommandRunner } from "../lib/command.ts";
import { CliFailure, fail, runMain } from "../lib/program.ts";
import { dotfilesTarget, resolveProfile } from "../profiles/current.ts";
import { templateData, validatePlatform } from "../profiles/selection.ts";
import { disableDevboxPhotoAnalysis } from "./darwin/photo-analysis.ts";
import { checkTemporarySource } from "./temporary-source.ts";
import { cleanupPersonal } from "./personal.ts";

const repoRoot = resolve(import.meta.dirname, "..");
const sourceDir = join(repoRoot, "chezmoi");
const home = process.env.HOME || "";
const configDir = join(home, ".config/dotfiles");

const usage = `Usage:
  bootstrap/apply-dotfiles.ts [--profile PROFILE] [--dry-run] [--verbose]

Applies the repo-local chezmoi source state for the selected profile to $HOME. When --profile is omitted, the stored profile is used,
followed by DOTFILES_PROFILE for first-time setup.`;

const Arguments = Schema.Struct({
  profile: Schema.optional(Schema.String),
  dryRun: Schema.Boolean,
  verbose: Schema.Boolean,
});

type Arguments = typeof Arguments.Type;

type ParsedArguments = { profile?: string; dryRun: boolean; verbose: boolean };

const parseArguments = Effect.fn("parseApplyDotfilesArguments")(function* (
  args: ReadonlyArray<string>,
) {
  const parsed: ParsedArguments = {
    dryRun: false,
    verbose: false,
  };

  for (let index = 0; index < args.length; index += 1) {
    switch (args[index]) {
      case "--profile": {
        const profile = args[index + 1];

        if (!profile || parsed.profile !== undefined) {
          return yield* fail("invalid --profile", 2);
        }

        parsed.profile = profile;
        index += 1;
        break;
      }

      case "--dry-run":
        parsed.dryRun = true;
        break;
      case "--verbose":
        parsed.verbose = true;
        break;
      default:
        return yield* fail(`unsupported argument ${args[index]}`, 2);
    }
  }

  return yield* Schema.decodeEffect(Arguments)(parsed).pipe(
    Effect.mapError((error) => new CliFailure({ exitCode: 2, message: error.message })),
  );
});

const ensureBootstrapTools = Effect.fn("ensureBootstrapTools")(function* () {
  const runner = yield* CommandRunner;
  const fs = yield* FileSystem.FileSystem;
  const template = yield* fs.readFileString(join(sourceDir, ".chezmoitemplates/mise.toml"));
  const tool = "chezmoi";

  const onPath = yield* runner
    .run("sh", ["-c", `command -v ${tool}`], { output: "capture" })
    .pipe(Effect.option);

  if (Option.isSome(onPath) && onPath.value.status === 0) {
    return;
  }

  const pin = new RegExp(`^${tool} = "([^"]+)"$`, "m").exec(template)?.[1];

  if (!pin) {
    return yield* fail(`${tool} is not on PATH and the mise template has no ${tool} pin`);
  }

  const located = yield* runner
    .run(
      "mise",
      ["--no-config", "x", `${tool}@${pin}`, "--", "sh", "-c", `dirname "$(command -v ${tool})"`],
      { output: "capture" },
    )
    .pipe(
      Effect.mapError(
        (error) =>
          new CliFailure({
            exitCode: 1,
            message: `cannot provision ${tool}@${pin} through mise: ${error.message}`,
          }),
      ),
    );

  const directory = located.stdout.trim().split("\n").at(-1) || "";

  if (located.status !== 0 || !directory.startsWith("/")) {
    return yield* fail(
      `cannot provision ${tool}@${pin} through mise (exit ${located.status}): ${located.stderr.trim() || "no stderr"}`,
    );
  }

  process.env.PATH = `${directory}:${process.env.PATH || ""}`;
});

const runCommand = Effect.fn("runApplyDotfilesCommand")(function* (
  command: string,
  args: ReadonlyArray<string>,
  output: "capture" | "inherit" = "capture",
) {
  const runner = yield* CommandRunner;

  const result = yield* runner
    .run(command, args, { cwd: repoRoot, stdin: "inherit", output })
    .pipe(Effect.mapError((error) => new CliFailure({ exitCode: 1, message: error.message })));

  if (result.status !== 0) {
    return yield* fail(`${command} exited ${result.status}`, result.status);
  }

  return result;
});

const program = Effect.gen(function* () {
  const rawArgs = process.argv.slice(2);

  if (rawArgs.length === 1 && (rawArgs[0] === "-h" || rawArgs[0] === "--help")) {
    yield* Console.log(usage);

    return;
  }

  const args = yield* parseArguments(rawArgs).pipe(Effect.tapError(() => Console.error(usage)));
  const fs = yield* FileSystem.FileSystem;

  if (!(yield* fs.exists(sourceDir))) {
    return yield* fail(`missing chezmoi source directory: ${sourceDir}`);
  }

  if (!home) {
    return yield* fail("HOME is required");
  }

  const {
    target: profile,
    selectInitial,
    publish,
    change,
  } = args.dryRun
    ? {
        target: yield* resolveProfile(args.profile).pipe(Effect.flatMap(validatePlatform)),
        selectInitial: Effect.void,
        publish: Effect.void,
        change: undefined,
      }
    : yield* dotfilesTarget(args.profile);

  if (profile === "agent") {
    if (!args.dryRun) {
      return yield* fail("Use ./dotfiles apply agent");
    }

    const { agentRuntime } = yield* Effect.promise(() => import("./agent.ts"));

    return yield* Effect.asVoid(agentRuntime("diff"));
  }

  yield* ensureBootstrapTools();

  const configLink = yield* fs.readLink(configDir).pipe(Effect.option);

  if (Option.isSome(configLink)) {
    return yield* fail(`canonical config directory must not be a symlink: ${configDir}`);
  }

  const configExists = yield* fs.exists(configDir);

  if (configExists && (yield* fs.stat(configDir)).type !== "Directory") {
    return yield* fail(`canonical config path must be a directory: ${configDir}`);
  }

  const temporarySource = process.env.DOTFILES_TEMPORARY_SOURCE === "1";

  if (temporarySource) {
    yield* checkTemporarySource(home);
  }

  const context: ChezmoiContext = {
    repoRoot,
    home,
    baseArgs: [
      "--source",
      sourceDir,
      "--destination",
      home,
      "--override-data",
      JSON.stringify({
        ...templateData(profile),
        temporarySource,
      }),
    ],
    dryRun: args.dryRun,
  };

  const { source } = yield* prepareAgentSource(configDir);
  yield* selectInitial;
  yield* linkAgentSource(configDir, source, args.dryRun);
  yield* validateLocalAgentFragments(configDir, args.dryRun);

  if (change) {
    yield* cleanupPersonal(home, sourceDir, change);
  }

  yield* backupPreexistingTargets(context);
  process.umask(0o022);
  const applyArgs = [...context.baseArgs, "--force", "apply"];

  if (args.dryRun) {
    applyArgs.push("--dry-run");
  }

  if (args.verbose) {
    applyArgs.push("--verbose");
  }

  yield* runCommand("chezmoi", applyArgs, "inherit");
  yield* disableDevboxPhotoAnalysis(profile, process.getuid?.() ?? -1, args.dryRun);
  yield* convergeUserManager(home, args.dryRun);
  yield* publish;
  yield* Console.log(
    `dotfiles ${args.dryRun ? "previewed" : "applied"} for ${profile} with chezmoi source ${sourceDir}`,
  );
}).pipe(Effect.scoped, Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

if (process.argv[1] && import.meta.filename === resolve(process.argv[1])) {
  runMain(program);
}
