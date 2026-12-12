#!/usr/bin/env node

import { NodeServices } from "@effect/platform-node";
import { Console, Effect, Layer, Option } from "effect";
import { pathToFileURL } from "node:url";
import { CommandRunner } from "../../lib/command.ts";
import { readAppBundleInfo } from "../../lib/darwin/dmg-app.ts";
import { fail, runMain } from "../../lib/program.ts";
import { clearlyAppPath, clearlyBundleId } from "./install-workstation-apps.ts";

type DefaultAppRule = {
  readonly label: string;
  readonly appPath: string;
  readonly bundleId: string;
  readonly targets: ReadonlyArray<string>;
  readonly probeExtensions: ReadonlyArray<string>;
  readonly role: "all" | "editor" | "viewer";
};

export const defaultAppRules: ReadonlyArray<DefaultAppRule> = [
  {
    label: "Clearly",
    appPath: clearlyAppPath,
    bundleId: clearlyBundleId,
    targets: ["net.daringfireball.markdown"],
    probeExtensions: ["md", "markdown"],
    role: "all",
  },
];

const commandTimeoutMs = 30_000;

const usage = `Usage:
  bootstrap/darwin/configure-default-apps.ts [--check]

Applies or verifies macOS default document handlers with duti.`;

const queryDefaultBundleId = Effect.fn("queryDefaultBundleId")(function* (extension: string) {
  const result = yield* (yield* CommandRunner).run("duti", ["-x", extension], {
    timeoutMs: commandTimeoutMs,
  });

  if (result.status !== 0) {
    return Option.none();
  }

  const bundleId = result.stdout
    .split(/\r?\n/)
    .map((line) => line.trim())
    .at(2);

  return bundleId ? Option.some(bundleId) : Option.none();
});

const findDriftingExtensions = Effect.fn("findDriftingExtensions")(function* (
  rule: DefaultAppRule,
) {
  const drifting: Array<string> = [];

  for (const extension of rule.probeExtensions) {
    const current = yield* queryDefaultBundleId(extension);

    if (Option.isNone(current) || current.value !== rule.bundleId) {
      drifting.push(extension);
    }
  }

  return drifting;
});

export const configureDefaultApps = Effect.fn("configureDefaultApps")(function* (
  checkOnly: boolean,
) {
  const runner = yield* CommandRunner;

  const dutiCheck = yield* runner
    .run("duti", ["-V"], { timeoutMs: commandTimeoutMs })
    .pipe(Effect.catch(() => fail("duti is required; install the workstation Brewfile first")));

  if (dutiCheck.status !== 0) {
    return yield* fail("duti is required; install the workstation Brewfile first");
  }

  let updated = false;

  for (const rule of defaultAppRules) {
    const info = yield* readAppBundleInfo(rule.appPath);

    if (Option.isNone(info) || info.value.CFBundleIdentifier !== rule.bundleId) {
      return yield* fail(`${rule.label} is not installed at ${rule.appPath}`);
    }

    const drifting = yield* findDriftingExtensions(rule);

    if (drifting.length === 0) {
      continue;
    }

    if (checkOnly) {
      return yield* fail(
        `default app drift for ${rule.label}: ${drifting.map((ext) => `.${ext}`).join(", ")}`,
      );
    }

    for (const target of rule.targets) {
      const result = yield* runner.run("duti", ["-s", rule.bundleId, target, rule.role], {
        timeoutMs: commandTimeoutMs,
      });

      if (result.status !== 0) {
        return yield* fail(
          `duti -s ${rule.bundleId} ${target} ${rule.role} exited ${result.status}: ${result.stderr.trim()}`.trim(),
        );
      }
    }

    const remaining = yield* findDriftingExtensions(rule);

    if (remaining.length > 0) {
      yield* Console.log(
        `default app change requested for ${rule.label} (${remaining.map((ext) => `.${ext}`).join(", ")}); confirm the macOS prompt if shown`,
      );
    }

    updated = true;
  }

  yield* Console.log(updated ? "default apps applied" : "default apps ok");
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
    return yield* fail("default app configuration requires macOS");
  }

  yield* configureDefaultApps(checkOnly);
}).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, NodeServices.layer)));

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  runMain(main);
}
