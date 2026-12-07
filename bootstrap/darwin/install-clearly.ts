#!/usr/bin/env node

import { NodeServices } from "@effect/platform-node";
import { Console, Effect, Layer, Option } from "effect";
import { pathToFileURL } from "node:url";
import { CommandRunner } from "../../lib/command.ts";
import { installAppFromDmg, readAppBundleInfo } from "../../lib/darwin/dmg-app.ts";
import { fail, runMain } from "../../lib/program.ts";

export const clearlyAppPath = "/Applications/Clearly.app";
export const clearlyBundleId = "com.sabotage.clearly";
export const clearlyTeamId = "W33JZPPPFN";

export const clearlyDmgUrl =
  "https://github.com/Shpigford/clearly/releases/latest/download/Clearly.dmg";

const usage = `Usage:
  bootstrap/darwin/install-clearly.ts [--check]

Installs or verifies Clearly at /Applications/Clearly.app from its signed
GitHub release disk image. Sparkle owns subsequent updates.`;

export const ensureClearly = Effect.fn("ensureClearly")(function* (checkOnly: boolean) {
  const existing = yield* readAppBundleInfo(clearlyAppPath);

  if (Option.isSome(existing)) {
    if (existing.value.CFBundleIdentifier !== clearlyBundleId) {
      return yield* fail(
        `unexpected bundle at ${clearlyAppPath}: ${existing.value.CFBundleIdentifier}`,
      );
    }

    const version =
      existing.value.CFBundleShortVersionString ?? existing.value.CFBundleVersion ?? "installed";

    yield* Console.log(`Clearly ok (${version})`);

    return;
  }

  if (checkOnly) {
    return yield* fail(`Clearly is not installed at ${clearlyAppPath}`);
  }

  const installed = yield* installAppFromDmg({
    url: clearlyDmgUrl,
    target: clearlyAppPath,
    tempPrefix: "clearly-install",
    dmgName: "Clearly.dmg",
    label: "Clearly",
    bundleId: clearlyBundleId,
    teamId: clearlyTeamId,
    signer: "Clearly",
    replaceExisting: false,
  });

  const version = installed.CFBundleShortVersionString ?? installed.CFBundleVersion ?? "installed";
  yield* Console.log(`Installed Clearly (${version}) at ${clearlyAppPath}`);
});

const main = Effect.gen(function* () {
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
    return yield* fail("Clearly requires macOS");
  }

  yield* ensureClearly(checkOnly);
}).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, NodeServices.layer)));

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  runMain(main);
}
