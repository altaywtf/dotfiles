#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Console, Effect, Layer, Option } from "effect";
import { pathToFileURL } from "node:url";
import { CommandRunner } from "../../lib/command.ts";
import {
  type DmgInstallOptions,
  installAppFromDmg,
  readAppBundleInfo,
} from "../../lib/darwin/dmg-app.ts";
import { fail, runMain } from "../../lib/program.ts";
import { ensureBrowse } from "./browse-cli.ts";

export const openCodeAppPath = "/Applications/OpenCode.app";
export const openCodeBundleId = "ai.opencode.desktop";
export const openCodeTeamId = "5NZ4Q7NXJ4";

export const openCodeDmgUrl = `https://github.com/anomalyco/opencode/releases/latest/download/opencode-desktop-mac-${process.arch === "arm64" ? "arm64" : "x64"}.dmg`;

const usage = `Usage:
  bootstrap/darwin/install-workstation-apps.ts [--check]

Install missing workstation apps and the Browse CLI from their releases or check existing installs.`;

const openCode = {
  url: openCodeDmgUrl,
  target: openCodeAppPath,
  tempPrefix: "opencode-install",
  dmgName: "OpenCode.dmg",
  label: "OpenCode",
  bundleId: openCodeBundleId,
  teamId: openCodeTeamId,
  signer: "Anomaly",
};

const ensureApp = Effect.fn("ensureApp")(function* (
  app: Omit<DmgInstallOptions, "replaceExisting">,
  checkOnly: boolean,
) {
  const existing = yield* readAppBundleInfo(app.target);

  if (Option.isSome(existing) && existing.value.CFBundleIdentifier !== app.bundleId) {
    return yield* fail(`unexpected bundle at ${app.target}: ${existing.value.CFBundleIdentifier}`);
  }

  if (checkOnly && Option.isNone(existing)) {
    return yield* fail(`${app.label} is not installed at ${app.target}`);
  }

  const info = Option.isSome(existing)
    ? existing.value
    : yield* installAppFromDmg({ ...app, replaceExisting: false });

  const version = info.CFBundleShortVersionString ?? info.CFBundleVersion ?? "installed";
  yield* Console.log(`${app.label} ok (${version})`);
});

export const ensureOpenCode = (checkOnly: boolean) => ensureApp(openCode, checkOnly);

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
    return yield* fail("Workstation apps require macOS");
  }

  yield* ensureOpenCode(checkOnly);
  yield* ensureBrowse(process.env.HOME || "", checkOnly);
}).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  runMain(main);
}
