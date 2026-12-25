import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Effect, FileSystem, Layer } from "effect";
import assert from "node:assert/strict";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { CommandRunner } from "../lib/command.ts";
import { readPersistedProfile, resolveProfile } from "../profiles/current.ts";
import { readProfileModelEffect } from "../profiles/model.ts";
import { templateData } from "../profiles/selection.ts";

import { runWrapperResult, cleanupFixtures } from "./agent-fragments-fixture.ts";
import { test } from "vite-plus/test";

const repoRoot = resolve(fileURLToPath(new URL("..", import.meta.url)));
const modelPath = join(repoRoot, "profiles/profiles.json");

const program = Effect.scoped(
  Effect.gen(function* () {
    const fs = yield* FileSystem.FileSystem;
    const runner = yield* CommandRunner;
    const temporary = yield* fs.makeTempDirectoryScoped({ prefix: "dotfiles-profiles." });
    const model = yield* readProfileModelEffect(modelPath);
    const profiles = Object.keys(model.profiles);

    const run = (
      command: string,
      args: ReadonlyArray<string> = [],
      options: { env?: Readonly<Record<string, string>>; cwd?: string } = {},
    ) => runner.run(command, args, { env: options.env, cwd: options.cwd });

    for (const script of ["bootstrap/darwin/configure-power.ts", "verify/bootstrap.ts"]) {
      const result = yield* run(process.execPath, [
        join(repoRoot, script),
        "workstation",
        "devbox",
      ]);

      assert.notEqual(result.status, 0, `${script} accepted duplicate profiles`);
    }

    const profileHome = join(temporary, "profile-resolution");
    const marker = join(profileHome, ".config/dotfiles/profile");
    yield* fs.makeDirectory(join(profileHome, ".config/dotfiles"), { recursive: true });
    yield* fs.writeFileString(marker, "devbox personal\n", { mode: 0o600 });
    assert.equal(
      yield* resolveProfile(undefined, { HOME: profileHome, DOTFILES_PROFILE: "workstation" }),
      "devbox personal",
    );
    yield* fs.remove(marker);
    assert.equal(
      yield* resolveProfile(undefined, { HOME: profileHome, DOTFILES_PROFILE: "devbox" }),
      "devbox",
    );
    assert.equal(
      (yield* resolveProfile(undefined, { HOME: profileHome, DOTFILES_PROFILE: "" }).pipe(
        Effect.flip,
      )).exitCode,
      2,
    );
    assert.equal(
      (yield* resolveProfile(undefined, { HOME: profileHome, DOTFILES_PROFILE: "invalid" }).pipe(
        Effect.flip,
      )).exitCode,
      2,
    );
    yield* fs.symlink(join(profileHome, "missing"), marker);
    assert.equal(
      (yield* resolveProfile(undefined, {
        HOME: profileHome,
        DOTFILES_PROFILE: "workstation",
      }).pipe(Effect.flip)).exitCode,
      3,
    );
    yield* fs.remove(marker);
    yield* fs.writeFileString(marker, "devbox\nextra\n", { mode: 0o600 });
    assert.equal((yield* readPersistedProfile(marker).pipe(Effect.option))._tag, "None");
    yield* fs.writeFileString(marker, "devbox\n", { mode: 0o666 });
    yield* fs.chmod(marker, 0o666);
    assert.equal((yield* readPersistedProfile(marker).pipe(Effect.option))._tag, "None");

    const unsafeMarker = yield* run(
      process.execPath,
      [join(repoRoot, "bootstrap/install.ts"), "--print-steps"],
      { env: { HOME: profileHome } },
    );

    assert.equal(unsafeMarker.status, 3, unsafeMarker.stderr);
    assert.match(unsafeMarker.stderr, /profile marker is missing or unsafe: .*chmod 600/);

    const agentHome = join(temporary, "agent-home");
    yield* fs.makeDirectory(join(agentHome, ".config/dotfiles"), { recursive: true });
    yield* fs.writeFileString(join(agentHome, ".config/dotfiles/profile"), "devbox personal\n", {
      mode: 0o600,
    });

    const resolved = yield* run(
      process.execPath,
      [join(repoRoot, "agents/resolve-profile.ts"), "--expected", "devbox personal"],
      { env: { HOME: agentHome } },
    );

    assert.equal(resolved.status, 0, resolved.stderr);
    assert.equal(resolved.stdout.trim(), "devbox personal");
    assert.equal(
      (yield* run(
        process.execPath,
        [join(repoRoot, "agents/resolve-profile.ts"), "--expected", "devbox"],
        { env: { HOME: agentHome } },
      )).status,
      3,
    );

    const canonicalSymlinkHome = join(temporary, "canonical-symlink-home");
    const canonicalTarget = join(temporary, "canonical-symlink-target");
    yield* fs.makeDirectory(join(canonicalSymlinkHome, ".config"), { recursive: true });
    yield* fs.makeDirectory(canonicalTarget);
    yield* fs.symlink(canonicalTarget, join(canonicalSymlinkHome, ".config/dotfiles"));
    assert.notEqual(
      (yield* run(
        process.execPath,
        [join(repoRoot, "bootstrap/apply-dotfiles.ts"), "--profile", "devbox"],
        { env: { HOME: canonicalSymlinkHome } },
      )).status,
      0,
    );
    assert.deepEqual(yield* fs.readDirectory(canonicalTarget), []);

    const renderedMise = (os: string, profile = "base", arch = "arm64") =>
      run("chezmoi", [
        "--source",
        join(repoRoot, "chezmoi"),
        "--destination",
        temporary,
        "--override-data",
        JSON.stringify({ ...templateData(profile), chezmoi: { os, arch } }),
        "cat",
        join(temporary, ".config/mise/config.toml"),
      ]);

    for (const [os, arch, supportsBlood] of [
      ["darwin", "amd64", false],
      ["darwin", "arm64", true],
      ["linux", "amd64", true],
      ["linux", "arm64", true],
    ] as const) {
      const { status, stderr, stdout: rendered } = yield* renderedMise(os, "base", arch);
      assert.equal(status, 0, stderr);

      if (supportsBlood) {
        assert.match(rendered, /^"github:anomalyco\/blood" = "\d+\.\d+\.\d+"$/m);
        assert.match(rendered, /^"github:uinaf\/recall" = "\d+\.\d+\.\d+"$/m);
      } else {
        assert.doesNotMatch(rendered, /^"github:(?:anomalyco\/blood|uinaf\/recall)"\s*=/m);
      }

      const claude = rendered.match(
        /^"github:anthropics\/claude-code" = \{ version = "[^"]+", matching_regex = "\^claude-(\w+)-/m,
      );

      assert.equal(claude?.[1], os);
      assert.match(rendered, /^"github:anomalyco\/tear" = "\d+\.\d+\.\d+"$/m);
      assert.equal(
        rendered.match(/^\[tools\]$/gm)?.length,
        1,
        "one [tools] table per rendered config",
      );
    }

    for (const part of [
      "mise.toml",
      "darwin/mise.toml",
      "linux/mise.toml",
      "devbox/mise.toml",
      "personal/mise.toml",
      "mise-tasks.toml",
    ]) {
      const parsed = yield* run("python3", [
        "-c",
        "import sys, tomllib; tomllib.loads(open(sys.argv[1]).read())",
        join(repoRoot, "chezmoi/.chezmoitemplates", part),
      ]);

      assert.equal(parsed.status, 0, `${part} is not plain TOML: ${parsed.stderr}`);
    }

    for (const profile of profiles) {
      if (profile === "agent") {
        assert.deepEqual(model.profiles.agent.installSteps, ["agent-runtime"]);
        assert.deepEqual(model.profiles.agent.agentLayers, []);
        continue;
      }

      const mise = yield* renderedMise("darwin", profile);
      assert.equal(mise.status, 0, mise.stderr);
      assert.match(mise.stdout, /^"github:anomalyco\/tear" = /m);
      assert.equal(
        /^"github:anomalyco\/opencode" =/m.test(mise.stdout),
        profile.startsWith("devbox"),
        profile,
      );
      assert.equal(/^"npm:greptile" =/m.test(mise.stdout), profile.endsWith(" personal"), profile);

      const destination = join(temporary, `render-${profile}`);
      yield* fs.makeDirectory(destination);
      const data = JSON.stringify(templateData(profile));

      const managed = yield* run("chezmoi", [
        "--source",
        join(repoRoot, "chezmoi"),
        "--destination",
        destination,
        "--override-data",
        data,
        "managed",
      ]);

      assert.equal(managed.status, 0, managed.stderr);
      assert.equal(
        managed.stdout
          .split("\n")
          .includes("Library/Application Support/com.mitchellh.ghostty/config"),
        process.platform === "darwin" && profile.startsWith("workstation"),
        profile,
      );
      assert.equal(
        managed.stdout.split("\n").includes("Library/LaunchAgents/local.dotfiles.opencode.plist"),
        process.platform === "darwin" &&
          ["devbox personal", "workstation personal"].includes(profile),
        profile,
      );

      for (const unit of ["service", "timer"]) {
        assert.equal(
          managed.stdout
            .split("\n")
            .includes(`.config/systemd/user/dotfiles-software-update.${unit}`),
          process.platform === "linux" && profile !== "devbox managed",
          profile,
        );
      }
    }

    const appliedHome = join(temporary, "devbox-applied");
    yield* fs.makeDirectory(appliedHome);
    const applied = runWrapperResult(appliedHome, "devbox");
    cleanupFixtures();
    assert.equal(applied.status, 0, applied.stderr);
    assert.equal(
      (yield* fs.readFileString(join(appliedHome, ".config/dotfiles/profile"))).trim(),
      "devbox",
    );

    const gitconfig = yield* fs.readFileString(join(appliedHome, ".gitconfig"));
    assert.match(gitconfig, /^\[core\]$/m);
    assert.match(gitconfig, /^\[gpg\]$/m);
    assert.match(gitconfig, /^\[include\]$/m);
  }).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices))),
);

test("profiles resolve, render and apply their managed paths", () => Effect.runPromise(program));
