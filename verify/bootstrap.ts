#!/usr/bin/env node

import { configureExternalCapabilities } from "../homebrew/external-capabilities.ts";

import { checkMacosDefaults } from "../bootstrap/darwin/macos-defaults.ts";
import { checkDevboxPhotoAnalysis } from "../bootstrap/darwin/photo-analysis.ts";
import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Console, Effect, FileSystem, Layer } from "effect";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { CommandRunner } from "../lib/command.ts";
import {
  brewfilePath,
  bundleDrift,
  profileBrewfiles,
  runHomebrewRaw,
  withLocalBrewfile,
} from "../homebrew/homebrew.ts";
import { fail, runMain } from "../lib/program.ts";
import { checkMiseDoctor, resolveZsh, runCleanZsh } from "./shell-probe.ts";
import { hostProbes } from "./host-probes.ts";
import { checkManagedContents } from "./managed-drift.ts";
import { createRuntime } from "../agents/runtime.ts";
import { readPersistedProfile } from "../profiles/current.ts";
import { validatePlatform } from "../profiles/selection.ts";
import { readProfileModelEffect, requireProfile } from "../profiles/model.ts";
import { errorMessage } from "../lib/diagnostics.ts";

const repoRoot = resolve(fileURLToPath(new URL("..", import.meta.url)));
const usage = "Usage:\n  verify/bootstrap.ts [--profile PROFILE] [--desktop] [--verbose]";

// renovate: datasource=pypi depName=PyYAML
const PYYAML_VERSION = "6.0.5";

const program = Effect.gen(function* () {
  const argv = process.argv.slice(2);
  let requested: string | undefined;
  let desktop = false;
  let verbose = false;

  for (let argument = argv.shift(); argument !== undefined; argument = argv.shift()) {
    if (argument === "--profile") {
      if (requested || argv.length === 0) {
        return yield* fail(usage, 2);
      }

      requested = argv.shift();
    } else if (argument === "--desktop") {
      desktop = true;
    } else if (argument === "--verbose") {
      verbose = true;
    } else if (argument === "-h" || argument === "--help") {
      yield* Console.log(usage);

      return;
    } else if (argument.startsWith("-") || requested) {
      return yield* fail(usage, 2);
    } else {
      requested = argument;
    }
  }

  const profile = yield* readPersistedProfile(
    join(process.env.HOME ?? "", ".config/dotfiles/profile"),
  ).pipe(Effect.flatMap(validatePlatform));

  if (requested !== undefined && requested !== profile) {
    return yield* fail(`installed profile does not match ${requested}`);
  }

  const model = yield* readProfileModelEffect(join(repoRoot, "profiles/profiles.json"));
  const config = requireProfile(model, profile);

  if (profile === "agent" && !desktop) {
    const { agentRuntime } = yield* Effect.promise(() => import("../bootstrap/agent.ts"));

    return yield* Effect.asVoid(agentRuntime("check"));
  }

  if (desktop && !config.capabilities.devbox) {
    return yield* fail("--desktop requires a devbox profile", 2);
  }

  const fs = yield* FileSystem.FileSystem;
  const runner = yield* CommandRunner;
  const home = process.env.HOME || "";
  const darwin = process.platform === "darwin";
  const probes = hostProbes(config.capabilities, darwin);
  const zsh = yield* resolveZsh();
  let edited = 0;
  let todo = 0;

  const remind = Effect.fn("remind")(function* (line: string) {
    todo += 1;
    yield* Console.warn(`to do: ${line}`);
  });

  const shell = Effect.fn("bootstrapShellCheck")(function* (
    command: string,
    flags: "-lic" | "-ic" = "-lic",
  ) {
    const result = yield* runCleanZsh(flags, command);

    if (result.status !== 0) {
      return yield* fail(command);
    }

    return result.stdout.trim();
  });

  const command = Effect.fn("bootstrapCommandCheck")(function* (
    binary: string,
    args: ReadonlyArray<string> = [],
  ) {
    const result = yield* runner.run(binary, args, { output: "capture" });

    if (result.status !== 0) {
      return yield* fail(`${binary} ${args.join(" ")}`);
    }

    return result.stdout.trim();
  });

  const shellChecks = (checks: ReadonlyArray<string>) =>
    Effect.forEach(checks, (check) => shell(check), { concurrency: "unbounded", discard: true });

  const commonTools = shellChecks([
    "age --version",
    ...(darwin ? ["brew --version"] : []),
    "chezmoi --version",
    "gh --version",
    "git --version",
    "mise --version",
    "jq --version",
    "rg --version",
  ]);

  const environment = Effect.gen(function* () {
    yield* checkMiseDoctor("login interactive", "-lic");
    yield* checkMiseDoctor("interactive", "-ic");

    const trust = yield* runner.run(process.execPath, [
      join(repoRoot, "bootstrap/trust-agent-worktrees.ts"),
      "--check",
    ]);

    if (trust.status !== 0) {
      return yield* fail("trusted agent worktrees");
    }

    const truecolor = yield* runner.run("/usr/bin/env", [
      "-u",
      "COLORTERM",
      "TERM=xterm-ghostty",
      zsh,
      "-ic",
      '[[ "$COLORTERM" = truecolor ]]',
    ]);

    if (truecolor.status !== 0) {
      return yield* fail(
        "interactive zsh does not set COLORTERM=truecolor for Ghostty SSH sessions",
      );
    }

    if (probes.ghosttyConfig) {
      const ghostty = yield* fs.readFileString(
        join(home, "Library/Application Support/com.mitchellh.ghostty/config"),
      );

      if (!ghostty.split(/\r?\n/).includes("shell-integration-features = ssh-env,ssh-terminfo")) {
        return yield* fail("Ghostty SSH integration is not configured");
      }
    }

    if (probes.remotePrompt) {
      const prompt = yield* runner.run("/usr/bin/env", [
        zsh,
        "-ic",
        '[[ "$PROMPT" == *"%n@%m"* ]] && [[ -d "$ZSH" ]]',
      ]);

      if (prompt.status !== 0) {
        return yield* fail(
          "devbox shells do not show user@host in PROMPT with oh-my-zsh installed",
        );
      }
    }
  });

  const runtime = Effect.gen(function* () {
    const missingTools = yield* shell("mise ls --current --missing --no-header");

    if (missingTools) {
      return yield* fail(`mise reports missing tools:\n${missingTools}`);
    }

    yield* shell("node --version");
    const nodePath = yield* shell("mise which node");
    const nodeRoot = yield* shell("mise where node");

    if (!nodePath.startsWith(`${nodeRoot}/`)) {
      return yield* fail("Node is not owned by mise");
    }

    yield* shellChecks([
      "pnpm --version",
      "npm --version",
      "playwright-cli --version",
      "ruby --version",
    ]);

    const headlessShell = (yield* shell(
      "playwright-cli install-browser chromium --only-shell --dry-run",
    )).match(
      /^\S.*Headless Shell .*\n\s+Install location:\s+(\S.*)\n\s+Download url:\s+\S*\/([^/\s]+)\.zip$/m,
    );

    if (!headlessShell) {
      return yield* fail(
        "playwright-cli dry run did not report a Chromium headless shell location",
      );
    }

    const [, headlessShellRoot, headlessShellArchive] = headlessShell;

    if (!(yield* fs.exists(join(headlessShellRoot, "INSTALLATION_COMPLETE")))) {
      return yield* fail("Playwright Chromium headless shell is not installed");
    }

    if (darwin) {
      yield* command(join(headlessShellRoot, headlessShellArchive, "chrome-headless-shell"), [
        "--version",
      ]);
    }

    if ((yield* shell("command -v vp >/dev/null 2>&1; printf %s $?")) === "0") {
      return yield* fail("vp is available globally; Vite+ must resolve from each repository");
    }

    if ((yield* shell("npm config get prefix")) !== nodeRoot) {
      return yield* fail("npm prefix is outside mise Node");
    }

    if ((yield* shell("npm root --global")) !== `${nodeRoot}/lib/node_modules`) {
      return yield* fail("npm global root is outside mise Node");
    }

    if ((yield* shell("npm exec --yes -- node -p process.execPath")) !== `${nodeRoot}/bin/node`) {
      return yield* fail("npm exec child Node is outside mise Node");
    }
  });

  const developerTools = Effect.gen(function* () {
    yield* shellChecks([
      "python --version",
      `python -c 'import yaml; assert yaml.__version__ == "${PYYAML_VERSION}"'`,
      "uv --version",
      "gh stack --help",
      "bun --version",
      "java -version",
      "codex --version",
      "claude --version",
      "glab --version",
      "aws --version",
      "topgrade --version",
    ]);

    if ((yield* shell("gh auth status >/dev/null 2>&1; printf %s $?")) !== "0") {
      yield* remind("GitHub login: run gh auth login");
    }

    const androidHome = yield* shell('printf %s "$ANDROID_HOME"');

    if (!androidHome && !darwin) {
      return;
    }

    if (!androidHome || !(yield* fs.exists(androidHome))) {
      return yield* fail("ANDROID_HOME is missing");
    }

    for (const [name, path] of [
      ["adb", "platform-tools/adb"],
      ["emulator", "emulator/emulator"],
      ["sdkmanager", "cmdline-tools/latest/bin/sdkmanager"],
    ]) {
      if ((yield* shell(`command -v ${name}`)) !== join(androidHome, path)) {
        return yield* fail(`${name} does not resolve from ANDROID_HOME`);
      }
    }
  });

  const profileTools = Effect.gen(function* () {
    yield* shellChecks(probes.commands);

    for (const script of probes.scripts) {
      yield* command(process.execPath, [join(repoRoot, script), "--check"]);
    }
  });

  const homebrew = Effect.gen(function* () {
    if (!darwin) {
      return;
    }

    const external = yield* configureExternalCapabilities(repoRoot, model, profile);

    for (const file of yield* withLocalBrewfile(repoRoot, profileBrewfiles(model, profile))) {
      const result = yield* runHomebrewRaw(
        "brew",
        ["bundle", "check", "--no-upgrade", "--file", brewfilePath(repoRoot, file)],
        {
          env: {
            ...external,
            HOMEBREW_BUNDLE_DOTFILES_PROFILE: profile,
            HOMEBREW_NO_AUTO_UPDATE: "1",
          },
        },
      );

      if (result.status !== 0) {
        return yield* fail(
          `missing Homebrew dependencies from ${file}${result.stderr.trim() ? `\n${result.stderr.trim()}` : ""}`,
        );
      }
    }

    const drift = yield* bundleDrift(repoRoot, model, profile);

    if (drift.trim()) {
      return yield* fail(
        `installed Homebrew packages drift from the profile manifests and local Brewfile:\n${drift}`,
      );
    }
  });

  const configuration = Effect.gen(function* () {
    const paths = [join(home, ".config/dotfiles/profile"), join(home, ".codex/config.toml")];

    for (const path of paths) {
      if (!(yield* fs.exists(path))) {
        return yield* fail(`missing ${path}`);
      }
    }

    const shims = join(process.env.MISE_DATA_DIR || join(home, ".local/share/mise"), "shims");

    const managed = yield* checkManagedContents(
      createRuntime({ ...process.env, PATH: `${shims}:${process.env.PATH ?? ""}` }),
      { repoRoot, home, profile },
      config.agentLayers,
    );

    edited = managed.edited.length;
    yield* Effect.forEach(managed.edited, (line) => Console.warn(`warning: ${line}`));

    if (managed.broken.length > 0) {
      return yield* fail(managed.broken.join("\n"));
    }

    if (!(yield* fs.exists(join(home, ".gitconfig.local")))) {
      yield* remind("Git identity: run ./identity/configure-git.ts");
    }

    if ((yield* readPersistedProfile(join(home, ".config/dotfiles/profile"))) !== profile) {
      return yield* fail(`installed profile does not match ${profile}`);
    }

    if (yield* fs.exists(join(home, ".config/dotfiles/identity.toml"))) {
      yield* command(process.execPath, [
        join(repoRoot, "bootstrap/cli.ts"),
        "identity",
        "doctor",
        "--json",
      ]);
    }

    const codex = yield* fs.readFileString(join(home, ".codex/config.toml"));

    if (/^forced_login_method\s*=/m.test(codex.split(/^\s*\[/m)[0] || "")) {
      return yield* fail("Codex forced_login_method must be absent");
    }
  });

  const host = Effect.gen(function* () {
    if (!darwin) {
      return;
    }

    yield* checkDevboxPhotoAnalysis(profile, process.getuid?.() ?? -1);

    if (process.env.DOTFILES_SKIP_SPOTLIGHT_CHECK === "1") {
      yield* Console.log("skipped Spotlight check (DOTFILES_SKIP_SPOTLIGHT_CHECK=1)");
    } else {
      yield* checkMacosDefaults("spotlight");
    }

    if (desktop) {
      yield* command(process.execPath, [
        join(repoRoot, "bootstrap/darwin/configure-desktop.ts"),
        "--check",
      ]);
    }
  });

  const groups: ReadonlyArray<
    [
      string,
      Effect.Effect<
        void,
        Effect.Error<typeof commonTools | typeof homebrew | typeof configuration | typeof host>,
        CommandRunner | FileSystem.FileSystem
      >,
    ]
  > = [
    ["environment", environment],
    ["runtime", runtime],
    ["common-tools", commonTools],
    ["homebrew", homebrew],
    ["configuration", configuration],
    ["developer-tools", developerTools],
    ["profile-tools", profileTools],
    ["host", host],
  ];

  const started = Date.now();
  yield* Effect.forEach(
    groups,
    ([name, effect]) =>
      effect.pipe(
        Effect.tap(() => Console.log(`ok ${name}`)),
        Effect.tapError((error) => Console.error(`FAILED: ${name}: ${errorMessage(error)}`)),
      ),
    { concurrency: "unbounded", discard: true },
  );

  if (verbose) {
    yield* Console.log("all live probes completed");
  }

  const notes = [
    ...(edited > 0 ? [`${edited} edited`] : []),
    ...(todo > 0 ? [`${todo} to do`] : []),
  ];

  yield* Console.log(
    `bootstrap verification ok (${[profile, `${Math.floor((Date.now() - started) / 1000)}s`, ...notes].join(", ")})`,
  );
}).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

runMain(program);
