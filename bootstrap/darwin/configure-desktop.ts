#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Console, Effect, FileSystem, Layer } from "effect";
import { dirname, join, resolve } from "node:path";
import { CommandRunner } from "../../lib/command.ts";
import { fail, runMain } from "../../lib/program.ts";
import { readPersistedProfile } from "../../profiles/current.ts";
import { applyMacosDefaults, checkMacosDefaults } from "./macos-defaults.ts";

const repoRoot = resolve(import.meta.dirname, "../..");

const wallpaperIndex = join(
  process.env.HOME || "",
  "Library/Application Support/com.apple.wallpaper/Store/Index.plist",
);

const wallpaperSource = resolve(repoRoot, "bootstrap/darwin/assets/black-wallpaper.plist");

const usage = `Usage:
  bootstrap/darwin/configure-desktop.ts [--check]

Applies or verifies the owner desktop baseline for a macOS devbox: the settings
in mise.desktop.toml and a black system wallpaper.`;

const wallpaperIsBlack = Effect.fn("wallpaperIsBlack")(function* () {
  const fs = yield* FileSystem.FileSystem;

  if (!(yield* fs.exists(wallpaperIndex))) {
    return false;
  }

  const runner = yield* CommandRunner;

  const provider = yield* runner.run("plutil", [
    "-extract",
    "AllSpacesAndDisplays.Linked.Content.Choices.0.Provider",
    "raw",
    "-o",
    "-",
    wallpaperIndex,
  ]);

  if (provider.status !== 0 || provider.stdout.trim() !== "com.apple.wallpaper.choice.color") {
    return false;
  }

  const configuration = yield* runner.run("plutil", [
    "-extract",
    "AllSpacesAndDisplays.Linked.Content.Choices.0.Configuration",
    "raw",
    "-o",
    "-",
    wallpaperIndex,
  ]);

  if (configuration.status !== 0) {
    return false;
  }

  const decodedPath = yield* fs.makeTempFileScoped({
    prefix: "wallpaper-configuration.",
    suffix: ".plist",
  });

  yield* fs.writeFile(decodedPath, Buffer.from(configuration.stdout.trim(), "base64"));
  const decoded = yield* runner.run("plutil", ["-p", decodedPath]);

  return (
    decoded.status === 0 &&
    decoded.stdout.includes('"systemColor"') &&
    decoded.stdout.includes('"black"')
  );
});

const program = Effect.gen(function* () {
  let checkOnly = false;

  for (const argument of process.argv.slice(2)) {
    if (argument === "--check") {
      checkOnly = true;
    } else if (argument === "-h" || argument === "--help") {
      yield* Console.log(usage);

      return;
    } else {
      yield* Console.error(usage);

      return yield* fail(`unsupported argument ${argument}`, 2);
    }
  }

  if (process.platform !== "darwin") {
    return yield* fail("desktop baseline requires macOS");
  }

  const fs = yield* FileSystem.FileSystem;

  const profile = yield* readPersistedProfile(
    join(process.env.HOME ?? "", ".config/dotfiles/profile"),
  );

  const baseline = profile === "devbox personal" ? "desktop,personal-desktop" : "desktop";

  if (checkOnly) {
    yield* checkMacosDefaults(baseline);

    if (!(yield* wallpaperIsBlack())) {
      return yield* fail("desktop wallpaper is not black");
    }

    yield* Console.log("desktop baseline ok");

    return;
  }

  yield* applyMacosDefaults(baseline);

  const runner = yield* CommandRunner;
  const lint = yield* runner.run("plutil", ["-lint", wallpaperSource]);

  if (lint.status !== 0) {
    return yield* fail("black wallpaper plist is invalid");
  }

  yield* fs.makeDirectory(dirname(wallpaperIndex), { recursive: true });
  yield* fs.copyFile(wallpaperSource, wallpaperIndex);
  yield* fs.chmod(wallpaperIndex, 0o644);
  yield* Effect.forEach(
    ["Dock", "Finder", "WallpaperAgent"],
    (name) => runner.run("killall", [name], { output: "ignore" }).pipe(Effect.ignore),
    { concurrency: "unbounded" },
  );
  yield* Effect.sleep("1 second");

  yield* checkMacosDefaults(baseline);

  if (!(yield* wallpaperIsBlack())) {
    return yield* fail("desktop wallpaper did not converge");
  }

  yield* Console.log("desktop baseline applied");
}).pipe(Effect.scoped, Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

runMain(program);
