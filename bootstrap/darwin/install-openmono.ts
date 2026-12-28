#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Effect, FileSystem, Layer } from "effect";
import { createHash } from "node:crypto";
import { join } from "node:path";
import { CommandRunner, runChecked } from "../../lib/command.ts";
import { fail, runMain } from "../../lib/program.ts";
import openMono from "../openmono.json" with { type: "json" };

const digest = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex");

const main = Effect.gen(function* () {
  const home = process.env.HOME;
  const args = process.argv.slice(2);
  const check = args[0] === "--check";

  if (args.length !== (check ? 1 : 0)) {
    return yield* fail("Usage: bootstrap/darwin/install-openmono.ts [--check]", 2);
  }

  if (!home || process.platform !== "darwin") {
    return yield* fail("OpenMono setup requires macOS and HOME");
  }

  const fs = yield* FileSystem.FileSystem;
  const directory = join(home, "Library/Fonts");
  const missing = [];

  for (const [name, hash] of Object.entries(openMono.files)) {
    const path = join(directory, name);

    const info = yield* fs.stat(path).pipe(
      Effect.catchReason("PlatformError", "NotFound", () => fs.lstat(path)),
      Effect.catchReason("PlatformError", "NotFound", () => Effect.undefined),
    );

    if (!info) {
      missing.push({ name, path, hash });
    } else if (info.type !== "File" || digest(yield* fs.readFile(path)) !== hash) {
      return yield* fail(
        `${path} differs; move it aside and repeat the original dotfiles apply command`,
      );
    }
  }

  if (missing.length === 0) {
    return;
  }

  if (check) {
    return yield* fail(
      `missing ${missing.map((file) => file.path).join(", ")}; run ./dotfiles apply`,
    );
  }

  yield* fs.makeDirectory(directory, { recursive: true });
  const stage = yield* fs.makeTempDirectoryScoped({ directory, prefix: ".openmono-" });
  const archive = join(stage, "OpenMonoNerd.zip");
  yield* runChecked("curl", ["-q", "-fsSL", "--max-time", "120", "-o", archive, openMono.url]);

  if (digest(yield* fs.readFile(archive)) !== openMono.sha256) {
    return yield* fail("OpenMono Nerd archive failed SHA-256 verification");
  }

  yield* runChecked("unzip", [
    "-j",
    archive,
    ...missing.map(({ name }) => `${openMono.directory}/${name}`),
    "-d",
    stage,
  ]);

  for (const { name, path, hash } of missing) {
    const bytes = yield* fs.readFile(join(stage, name));

    if (digest(bytes) !== hash) {
      return yield* fail(`${name} failed SHA-256 verification`);
    }

    yield* fs.link(join(stage, name), path);
  }
}).pipe(Effect.scoped, Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

runMain(main);
