#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Console, Effect, Layer, Schema } from "effect";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { CommandRunner } from "../../lib/command.ts";
import { fail, runMain } from "../../lib/program.ts";

const browseReleaseService = "https://anoma.ly/release";

const Sha256 = Schema.String.pipe(Schema.check(Schema.isPattern(/^[0-9a-f]{64}$/)));

const ReleasePath = Schema.String.pipe(
  Schema.check(Schema.isPattern(/^\/release\/[\w./-]+\.tgz$/)),
);

const Manifest = Schema.fromJsonString(
  Schema.Struct({
    app: Schema.Literal("browse"),
    artifact: Schema.Literal("cli"),
    channel: Schema.Literal("stable"),
    release: Schema.Struct({
      version: Schema.NonEmptyString,
      targets: Schema.Record(Schema.String, Schema.Struct({ url: ReleasePath, sha256: Sha256 })),
    }),
  }),
);

const commandTimeoutMs = 30_000;

const runChecked = Effect.fnUntraced(function* (
  command: string,
  args: ReadonlyArray<string>,
  timeoutMs: number = commandTimeoutMs,
) {
  const result = yield* (yield* CommandRunner).run(command, args, { timeoutMs });

  if (result.status !== 0) {
    return yield* fail(`${command} exited ${result.status}: ${result.stderr.trim()}`.trim());
  }

  return result.stdout;
});

const download = Effect.fnUntraced(function* (target: string, binary: string) {
  const manifest = yield* Schema.decodeEffect(Manifest)(
    yield* runChecked("curl", ["-fsSL", `${browseReleaseService}/browse/cli/stable.json`]),
  ).pipe(Effect.catch(() => fail("the Browse release manifest is invalid")));

  const build = manifest.release.targets[target];

  if (!build) {
    return yield* fail(`Browse ${manifest.release.version} has no ${target} build`);
  }

  const directory = (yield* runChecked("mktemp", ["-d", "-t", "browse-install"])).trim();

  yield* Effect.gen(function* () {
    const archive = join(directory, "browse.tgz");
    const url = `${new URL(browseReleaseService).origin}${build.url}`;
    yield* runChecked("curl", ["-fsSL", "--max-time", "300", "-o", archive, url], 330_000);
    const digest = (yield* runChecked("shasum", ["-a", "256", archive])).split(" ")[0];

    if (digest !== build.sha256) {
      return yield* fail(`the Browse ${manifest.release.version} download failed its checksum`);
    }

    yield* runChecked("tar", ["-xzf", archive, "-C", directory]);
    yield* runChecked("mkdir", ["-p", join(binary, "..")]);
    yield* runChecked("install", [
      "-m",
      "755",
      join(directory, "package/bin/browse"),
      `${binary}.new`,
    ]);
    yield* runChecked("mv", ["-f", `${binary}.new`, binary]);
    yield* Console.log(`Browse ok (${manifest.release.version}, installed)`);
  }).pipe(Effect.ensuring(Effect.ignore(runChecked("rm", ["-rf", directory]))));
});

export const ensureBrowse = Effect.fn("ensureBrowse")(function* (
  home: string,
  checkOnly: boolean,
  arch: string = process.arch,
) {
  const binary = join(home, ".local/bin/browse");
  const runner = yield* CommandRunner;

  const existing = yield* runner
    .run(binary, ["version"], { timeoutMs: commandTimeoutMs })
    .pipe(Effect.catchTag("CommandError", () => Effect.succeed({ status: 127, stdout: "" })));

  if (existing.status === 0) {
    yield* Console.log(`Browse ok (${existing.stdout.trim() || "installed"})`);

    return;
  }

  if (checkOnly) {
    return yield* fail(`Browse is not installed at ${binary}`);
  }

  yield* download(arch === "arm64" ? "macos-arm64" : "macos-x64", binary);
});

const main = Effect.gen(function* () {
  const args = process.argv.slice(2);
  const checkOnly = args[0] === "--check";

  if (args.length > (checkOnly ? 1 : 0)) {
    return yield* fail("Usage: bootstrap/darwin/install-browse.ts [--check]", 2);
  }

  if (process.platform !== "darwin") {
    return yield* fail("Browse setup requires macOS");
  }

  yield* ensureBrowse(process.env.HOME || "", checkOnly);
}).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  runMain(main);
}
