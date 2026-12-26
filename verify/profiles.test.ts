import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Effect, FileSystem, Layer } from "effect";
import assert from "node:assert/strict";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { CommandRunner } from "../lib/command.ts";
import { readPersistedProfile, resolveProfile } from "../profiles/current.ts";
import { templateData } from "../profiles/selection.ts";

import { runWrapperResult, cleanupFixtures } from "./agent-fragments-fixture.ts";
import { test } from "vite-plus/test";

const repoRoot = resolve(fileURLToPath(new URL("..", import.meta.url)));

const program = Effect.scoped(
  Effect.gen(function* () {
    const fs = yield* FileSystem.FileSystem;
    const runner = yield* CommandRunner;
    const temporary = yield* fs.makeTempDirectoryScoped({ prefix: "dotfiles-profiles." });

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
    yield* fs.writeFileString(marker, "devbox\n");

    for (const mode of [0o620, 0o602]) {
      yield* fs.chmod(marker, mode);
      assert.equal((yield* readPersistedProfile(marker).pipe(Effect.option))._tag, "None");
    }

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

    const renderedMise = (os: string, arch: string) =>
      run("chezmoi", [
        "--source",
        join(repoRoot, "chezmoi"),
        "--destination",
        temporary,
        "--override-data",
        JSON.stringify({ ...templateData("base"), chezmoi: { os, arch } }),
        "cat",
        join(temporary, ".config/mise/config.toml"),
      ]);

    for (const [os, arch, supportsBlood] of [
      ["darwin", "amd64", false],
      ["darwin", "arm64", true],
      ["linux", "amd64", true],
      ["linux", "arm64", true],
    ] as const) {
      const { status, stderr, stdout: rendered } = yield* renderedMise(os, arch);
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
