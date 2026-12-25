#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Console, Effect, Layer } from "effect";
import { join, resolve } from "node:path";
import { CommandRunner } from "../lib/command.ts";
import { CliFailure, fail, runMain } from "../lib/program.ts";
import { beginProfile, profileModelFile, resolveProfile } from "../profiles/current.ts";
import { prepareAgentSource } from "../agents/agent-source.ts";
import { readProfileModelEffect, requireProfile } from "../profiles/model.ts";
import type { InstallStep } from "../profiles/model.ts";
import { templateData } from "../profiles/selection.ts";

const sourceRoot = resolve(import.meta.dirname, "..");
const repoRoot = process.env.DOTFILES_INSTALL_REPO_ROOT || sourceRoot;

const usage = `Usage:
  bootstrap/install.ts [--profile PROFILE] [--switch-profile | --agent-source DIR]
  bootstrap/install.ts --print-steps --profile PROFILE
  bootstrap/install.ts --maintenance [--profile PROFILE]

Applies per-user dotfiles and runs only the setup steps owned by the selected
role. An existing ~/.config/dotfiles/profile is used when --profile is omitted;
a different --profile needs --switch-profile to replace it.
--maintenance also installs declared packages and updates agent assets, preserving
Codex and Claude logins.`;

const execute = Effect.fn("executeInstallCommand")(function* (
  label: string,
  command: string,
  args: ReadonlyArray<string>,
  env?: Readonly<Record<string, string>>,
) {
  const runner = yield* CommandRunner;

  const result = yield* runner
    .run(command, args, { cwd: repoRoot, stdin: "inherit", output: "inherit", env })
    .pipe(
      Effect.mapError(
        (error) => new CliFailure({ exitCode: 1, message: `${label}: ${error.message}` }),
      ),
    );

  if (result.status !== 0) {
    return yield* fail(`${label} exited ${result.status}`, result.status);
  }
});

const bootstrap = (name: string) => resolve(repoRoot, "bootstrap", name);

const renderSettingsAfterPluginInstalls = (step: InstallStep, profile: string) => {
  const home = process.env.HOME ?? "";

  return execute(step, "chezmoi", [
    "--source",
    join(sourceRoot, "chezmoi"),
    "--destination",
    home,
    "--override-data",
    JSON.stringify(templateData(profile)),
    "--force",
    "apply",
    "--parent-dirs",
    join(home, ".claude/settings.json"),
  ]);
};

const runStep = Effect.fn("runInstallStep")(function* (
  step: InstallStep,
  transaction: Effect.Success<ReturnType<typeof beginProfile>>,
  maintenance: boolean,
) {
  const profile = transaction.target;

  switch (step) {
    case "apply-dotfiles":
      yield* execute(
        step,
        bootstrap("apply-dotfiles.ts"),
        ["--profile", profile],
        yield* transaction.delegate("apply"),
      );

      return yield* transaction.publish;
    case "install-oh-my-zsh":
      return yield* execute(step, bootstrap("install-oh-my-zsh.ts"), []);
    case "trust-agent-worktrees":
      return yield* execute(step, bootstrap("trust-agent-worktrees.ts"), []);
    case "install-gh-extensions":
      return yield* execute(step, bootstrap("install-gh-extensions.ts"), []);
    case "install-runtimes":
      yield* execute(step, "mise", ["install"]);

      return yield* execute(step, "mise", ["run", "dotfiles:runtime-packages"]);
    case "install-repository-dependencies":
      return yield* execute(step, "mise", [
        "exec",
        "--",
        "pnpm",
        "--dir",
        repoRoot,
        "install",
        "--frozen-lockfile",
      ]);
    case "configure-codex":
      return yield* execute(step, bootstrap("configure-codex.ts"), []);
    case "sync-agents":
      yield* execute(
        step,
        resolve(repoRoot, "agents/sync.ts"),
        ["--profile", profile, ...(maintenance ? ["--update"] : [])],
        yield* transaction.delegate("sync"),
      );

      return yield* renderSettingsAfterPluginInstalls(step, profile);
    case "install-workstation-apps":
      return yield* execute(step, bootstrap("darwin/install-workstation-apps.ts"), []);
    default: {
      const unsupported: never = step;

      return yield* fail(`unsupported install step: ${String(unsupported)}`, 2);
    }
  }
});

const miseShims = join(
  process.env.MISE_DATA_DIR || join(process.env.HOME || "", ".local/share/mise"),
  "shims",
);

if (!(process.env.PATH || "").split(":").includes(miseShims)) {
  process.env.PATH = `${miseShims}:${process.env.PATH || ""}`;
}

const program = Effect.gen(function* () {
  let profileInput: string | undefined;
  let printSteps = false;
  let maintenance = false;
  let switchProfile = false;
  let source: string | undefined;
  const args = process.argv.slice(2);

  for (let index = 0; index < args.length; index += 1) {
    const argument = args[index];

    if (argument === "--profile") {
      const value = args[index + 1];

      if (!value || profileInput !== undefined) {
        yield* Console.error(usage);

        return yield* fail("invalid --profile", 2);
      }

      profileInput = value;
      index += 1;
    } else if (argument === "--agent-source") {
      const value = args[++index];

      if (!value || value.startsWith("--") || source !== undefined) {
        return yield* fail("invalid --agent-source", 2);
      }

      source = value;
    } else if (argument === "--print-steps") {
      printSteps = true;
    } else if (argument === "--maintenance") {
      maintenance = true;
    } else if (argument === "--switch-profile" && !switchProfile) {
      switchProfile = true;
    } else if (argument === "-h" || argument === "--help") {
      yield* Console.log(usage);

      return;
    } else {
      yield* Console.error(usage);

      return yield* fail(`unsupported argument ${argument}`, 2);
    }
  }

  if ((printSteps && (maintenance || switchProfile || source)) || (maintenance && source)) {
    return yield* fail("invalid installer options", 2);
  }

  const modelPath =
    repoRoot === sourceRoot ? profileModelFile() : resolve(repoRoot, "profiles/profiles.json");

  const model = yield* readProfileModelEffect(modelPath).pipe(
    Effect.mapError((error) => new CliFailure({ exitCode: 2, message: error.message })),
  );

  if (printSteps) {
    const profile = yield* resolveProfile(profileInput);
    yield* Console.log(requireProfile(model, profile).installSteps.join("\n"));

    return;
  }

  const transaction = yield* beginProfile({
    requested: profileInput,
    guarded: switchProfile,
    maintenance,
    source,
  });

  const profile = transaction.target;
  const steps = requireProfile(model, profile).installSteps;

  if (steps[0] === "agent-runtime") {
    const { agentRuntime } = yield* Effect.promise(() => import("./agent.ts"));

    const { changes, apply } = yield* agentRuntime("apply");

    if (yield* transaction.selectInitial) {
      changes.push("profile.record");
    }

    yield* apply;
    yield* transaction.finish;

    return yield* Console.log(JSON.stringify({ changes }));
  }

  if (source || transaction.initial) {
    const { save } = yield* prepareAgentSource(
      join(process.env.HOME ?? "", ".config/dotfiles"),
      source,
    );

    yield* transaction.selectInitial;
    yield* save;
  }

  if (maintenance && process.platform === "darwin") {
    yield* execute("converge packages", resolve(repoRoot, "homebrew/brew-bundle.ts"), [
      "--maintenance",
      profile,
    ]);
  }

  for (const step of steps) {
    if (step !== "agent-runtime") {
      yield* runStep(step, transaction, maintenance);
    }
  }

  yield* transaction.finish;
}).pipe(Effect.scoped, Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

runMain(program);
