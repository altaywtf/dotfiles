#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Effect, FileSystem, Layer } from "effect";
import { homedir } from "node:os";
import { join } from "node:path";
import { CommandRunner, runChecked } from "../../lib/command.ts";
import { fail, runMain } from "../../lib/program.ts";

const version = "1.4.0";
const digest = "489a202b8f1cdc49ccfa3999068c62961b66c214b4062b50b180719a7fc017b7";
const url = `https://github.com/uinaf/slopwake/releases/download/v${version}/slopwake-${version}-macos-universal.zip`;

const requirement =
  'anchor apple generic and identifier "dev.uinaf.slopwake" and certificate leaf[subject.OU] = "54QY62678F"';

const verify = (app: string) =>
  runChecked("/usr/bin/codesign", ["--verify", "--strict", `-R=${requirement}`, app], {
    output: "inherit",
  }).pipe(Effect.asVoid);

const main = Effect.gen(function* () {
  if (process.platform !== "darwin" || process.argv.slice(2).some((arg) => arg !== "--check")) {
    return yield* fail("Usage on macOS: install-slopwake.ts [--check]", 2);
  }

  const fs = yield* FileSystem.FileSystem;
  const directory = join(homedir(), "Applications");
  const target = join(directory, "slopwake.app");

  if (yield* fs.exists(target)) {
    return yield* verify(target);
  }

  if (process.argv.includes("--check")) {
    return yield* fail("slopwake is missing");
  }

  yield* fs.makeDirectory(directory, { recursive: true });
  const stage = yield* fs.makeTempDirectoryScoped({ directory, prefix: ".slopwake-" });
  const archive = join(stage, "slopwake.zip");
  const app = join(stage, "slopwake.app");
  yield* runChecked("/usr/bin/curl", ["-q", "-fsSL", "--max-time", "120", "-o", archive, url]);
  const hash = yield* runChecked("/usr/bin/shasum", ["-a", "256", archive]);

  if (hash.stdout.split(" ")[0] !== digest) {
    return yield* fail("slopwake archive checksum mismatch");
  }

  yield* runChecked("/usr/bin/ditto", ["-x", "-k", archive, stage]);
  const plist = join(app, "Contents/Info.plist");

  for (const [key, expected] of [
    ["CFBundleIdentifier", "dev.uinaf.slopwake"],
    ["CFBundleShortVersionString", version],
  ] as const) {
    const field = yield* runChecked("/usr/bin/plutil", ["-extract", key, "raw", "-o", "-", plist]);

    if (field.stdout.trim() !== expected) {
      return yield* fail(`unexpected slopwake ${key}`);
    }
  }

  yield* runChecked("/bin/chmod", ["-R", "u+rwX,go+rX,go-w", app]);
  yield* verify(app);
  yield* runChecked("/usr/bin/codesign", ["--verify", "--deep", "--strict", app]);
  yield* runChecked("/usr/sbin/spctl", ["--assess", "--type", "execute", app]);
  yield* fs.rename(app, target);

  return yield* verify(target);
}).pipe(Effect.scoped, Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

runMain(main);
