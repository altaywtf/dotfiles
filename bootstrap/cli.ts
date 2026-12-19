#!/usr/bin/env node

import { NodeServices } from "@effect/platform-node";
import { Console, Effect, Layer } from "effect";
import { homedir } from "node:os";
import { resolve } from "node:path";
import { CommandRunner } from "../lib/command.ts";
import { saveAgentSource } from "../agents/agent-source.ts";
import { CliFailure, fail, runMain } from "../lib/program.ts";
import { resolveProfile } from "../profiles/current.ts";
import { readProfileModelEffect } from "../profiles/model.ts";

const sourceRoot = resolve(import.meta.dirname, "..");
const repoRoot = process.env.DOTFILES_OPERATOR_REPO_ROOT || sourceRoot;
const defaultProfile = "developer";

const usage = `Usage: ./dotfiles diff|check [PROFILE]
       ./dotfiles apply [PROFILE] [--switch-profile] [--agent-source DIR]

  diff   Preview per-user convergence
  apply  Converge the selected per-user profile
  check  Check the live per-user profile

PROFILE defaults to the stored ~/.config/dotfiles/profile, then ${defaultProfile}.
apply refuses a PROFILE other than the stored one unless --switch-profile is given.
--agent-source stores DIR as this machine's private agent source.
Homebrew packages, identities, secrets, and host-wide settings remain separate.`;

const delegate = Effect.fn("delegateDotfilesCommand")(function* (
  owner: string,
  args: ReadonlyArray<string>,
  commandName: string,
  profile: string,
) {
  const runner = yield* CommandRunner;

  const result = yield* runner.run(resolve(repoRoot, owner), args, {
    cwd: repoRoot,
    stdin: "inherit",
    output: "inherit",
  });

  if (result.status !== 0) {
    return yield* fail(
      `${owner} failed; fix the error above and rerun ./dotfiles ${commandName} ${profile}`,
      result.status,
    );
  }
});

const program = Effect.gen(function* () {
  const argv = process.argv.slice(2);

  if (argv[0] === "identity") {
    const { identity } = yield* Effect.promise(() => import("../identity/cli.ts"));
    yield* Effect.sync(() => identity(argv.slice(1)));

    return;
  }

  if (argv.length === 1 && (argv[0] === "-h" || argv[0] === "--help")) {
    yield* Console.log(usage);

    return;
  }

  const switchProfile = argv.includes("--switch-profile");
  const agentSourceIndex = argv.indexOf("--agent-source");
  const agentSource = agentSourceIndex === -1 ? undefined : argv[agentSourceIndex + 1];

  const args = argv.filter(
    (argument, index) =>
      argument !== "--switch-profile" &&
      (agentSourceIndex === -1 || (index !== agentSourceIndex && index !== agentSourceIndex + 1)),
  );

  const optionCount = (switchProfile ? 1 : 0) + (agentSourceIndex === -1 ? 0 : 2);

  if (
    args.length < 1 ||
    args.length > 2 ||
    argv.length - args.length !== optionCount ||
    ((switchProfile || agentSourceIndex !== -1) && args[0] !== "apply") ||
    (agentSourceIndex !== -1 && (!agentSource || agentSource.startsWith("--")))
  ) {
    yield* Console.error(usage);

    return yield* fail("invalid operator arguments", 2);
  }

  const commandName = args[0];

  const requestedProfile =
    args[1] ??
    (yield* resolveProfile(undefined, { ...process.env, DOTFILES_PROFILE: defaultProfile }).pipe(
      Effect.mapError(
        (error) => new CliFailure({ exitCode: error.exitCode, message: error.message }),
      ),
    ));

  const model = yield* readProfileModelEffect(
    resolve(repoRoot, "chezmoi/.chezmoidata/profiles.json"),
  );

  if (!Object.hasOwn(model.profiles, requestedProfile)) {
    yield* Console.error(`unsupported profile: ${requestedProfile}`);
    yield* Console.error(usage);

    return yield* fail("unsupported profile", 2);
  }

  const profile = requestedProfile;

  if (profile === "agent" && agentSource !== undefined) {
    return yield* fail("agent does not install personal sources", 2);
  }

  yield* Console.error(
    "Not included: Homebrew packages, identities, secrets, or host-wide settings.",
  );

  switch (commandName) {
    case "diff":
      yield* Console.log(`Per-user convergence steps for ${profile}:`);
      yield* delegate(
        "bootstrap/install.ts",
        ["--print-steps", "--profile", profile],
        commandName,
        profile,
      );
      yield* Console.log("\nDotfile changes:");

      return yield* delegate(
        "bootstrap/apply-dotfiles.ts",
        ["--profile", profile, "--dry-run", "--verbose"],
        commandName,
        profile,
      );
    case "apply":
      if (agentSource !== undefined) {
        yield* saveAgentSource(resolve(homedir(), ".config/dotfiles"), agentSource);
      }

      return yield* delegate(
        "bootstrap/install.ts",
        ["--profile", profile, ...(switchProfile ? ["--switch-profile"] : [])],
        commandName,
        profile,
      );
    case "check":
      return yield* delegate("verify/bootstrap.ts", ["--profile", profile], commandName, profile);
    default:
      yield* Console.error(`unsupported command: ${commandName}`);
      yield* Console.error(usage);

      return yield* fail("unsupported command", 2);
  }
}).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, NodeServices.layer)));

runMain(program);
