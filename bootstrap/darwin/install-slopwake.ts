#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Effect, FileSystem, Layer } from "effect";
import { homedir } from "node:os";
import { join } from "node:path";
import { CommandRunner, runChecked } from "../../lib/command.ts";
import { fail, runMain } from "../../lib/program.ts";

const installer =
  "https://raw.githubusercontent.com/uinaf/slopwake/5b186bb8305489590b0448e1f05e951872cf364d/scripts/install.sh";

const digest = "e0818f4c1235d9d7b374177b1128ccfc636659fd6f0c7b55f512a7a79d4ba69b";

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

  for (const app of [target, "/Applications/slopwake.app"]) {
    if (yield* fs.exists(app)) {
      return yield* verify(app);
    }
  }

  if (process.argv.includes("--check")) {
    return yield* fail("slopwake is missing");
  }

  const script = yield* fs.makeTempFileScoped();
  yield* runChecked("/usr/bin/curl", ["-fsSL", "--max-time", "60", "-o", script, installer]);
  const hash = yield* runChecked("/usr/bin/shasum", ["-a", "256", script]);

  if (hash.stdout.split(" ")[0] !== digest) {
    return yield* fail("slopwake installer checksum mismatch");
  }

  yield* runChecked("/bin/bash", [script, "--install-dir", directory], {
    env: { PATH: "/usr/bin:/bin:/usr/sbin:/sbin" },
    output: "inherit",
    timeoutMs: 300_000,
  });

  return yield* verify(target);
}).pipe(Effect.scoped, Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

runMain(main);
