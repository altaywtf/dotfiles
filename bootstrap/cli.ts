#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Console, Effect, Layer } from "effect";
import { resolve } from "node:path";
import { CommandRunner } from "../lib/command.ts";
import { agentSourcePath } from "../agents/agent-source.ts";
import { fail, runMain } from "../lib/program.ts";
import { preflight, resolveProfile } from "../profiles/current.ts";
import { roleArguments, selectRole, validatePlatform } from "../profiles/selection.ts";

const sourceRoot = resolve(import.meta.dirname, "..");
const repoRoot = process.env.DOTFILES_OPERATOR_REPO_ROOT || sourceRoot;

const usage = `Usage: ./dotfiles diff|check [ROLE [--personal|--managed]]
       ./dotfiles apply [ROLE [--personal|--managed] [--switch-profile]] [--agent-source DIR]

  diff   Preview per-user convergence
  apply  Converge the selected per-user profile
  check  Check the live per-user profile

Choose base, devbox, workstation (macOS), or agent (Linux, no --personal).
Add --managed to a Linux devbox whose platform owns networking and updates.
Omit ROLE to use ~/.config/dotfiles/profile, then base.
Use --switch-profile to change the role or its options.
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
  const personal = argv.includes("--personal");
  const managed = argv.includes("--managed");
  const agentSourceIndex = argv.indexOf("--agent-source");
  const agentSource = agentSourceIndex === -1 ? undefined : argv[agentSourceIndex + 1];

  const args = argv.filter(
    (argument, index) =>
      argument !== "--switch-profile" &&
      argument !== "--personal" &&
      argument !== "--managed" &&
      (agentSourceIndex === -1 || (index !== agentSourceIndex && index !== agentSourceIndex + 1)),
  );

  const optionCount =
    Number(personal) + Number(managed) + Number(switchProfile) + (agentSourceIndex === -1 ? 0 : 2);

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

  const requested = yield* selectRole(args[1], { personal, managed }, switchProfile);

  const profile =
    commandName === "apply"
      ? yield* preflight({ requested, guarded: switchProfile, source: agentSource })
      : yield* resolveProfile(requested, { HOME: process.env.HOME }).pipe(
          Effect.flatMap(validatePlatform),
        );

  const retry = roleArguments(profile)
    .concat(switchProfile ? ["--switch-profile"] : [])
    .join(" ");

  yield* Console.error(
    "Not included: Homebrew packages, identities, secrets, or host-wide settings.",
  );

  switch (commandName) {
    case "diff":
      if (profile !== "agent") {
        yield* Console.error(
          "Preview excludes switch cleanup. Review docs/profiles.md before changing roles or options.",
        );
      }

      yield* Console.log(`Per-user convergence steps for ${profile}:`);
      yield* delegate(
        "bootstrap/install.ts",
        ["--print-steps", "--profile", profile],
        commandName,
        retry,
      );
      yield* Console.log("\nDotfile changes:");

      return yield* delegate(
        "bootstrap/apply-dotfiles.ts",
        ["--profile", profile, "--dry-run", "--verbose"],
        commandName,
        retry,
      );
    case "apply":
      return yield* delegate(
        "bootstrap/install.ts",
        [
          ...(requested ? ["--profile", requested] : []),
          ...(switchProfile ? ["--switch-profile"] : []),
          ...(agentSource ? ["--agent-source", agentSourcePath(agentSource)] : []),
        ],
        commandName,
        retry,
      );
    case "check":
      return yield* delegate("verify/bootstrap.ts", ["--profile", profile], commandName, retry);
    default:
      yield* Console.error(`unsupported command: ${commandName}`);
      yield* Console.error(usage);

      return yield* fail("unsupported command", 2);
  }
}).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

runMain(program);
