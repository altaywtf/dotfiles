#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Console, Effect, FileSystem, Layer, Option, Predicate, Schema } from "effect";
import { realpathSync } from "node:fs";
import { join } from "node:path";
import { writeFileAtomicEffect } from "../../lib/atomic-write.ts";
import { CommandRunner } from "../../lib/command.ts";
import { fail, runMain } from "../../lib/program.ts";

export const heliumBundleId = "net.imput.helium";
const verticalLayout = 2;
export const disabledFlags = ["helium-noise-canvas@2", "helium-noise-audio@2"] as const;
export const extensionProxy = "https://services.helium.imput.net/ext";

export const extensions = {
  aeblfdkhhhdcdjpifhhbdiojplfjncoa: "1Password",
  mfnicocicmmlkpjnaffgihfjhdgjkdjg: "OpenCode Browse",
} as const;

const browserSchemes = ["http", "https"] as const;
const JsonObject = Schema.Record(Schema.String, Schema.Json);

type JsonObject = typeof JsonObject.Type;

const usage = `Usage:
  bootstrap/darwin/configure-helium.ts [--skip-running]

Makes Helium the default browser, turns on vertical tabs in every Helium
profile, disables the canvas and audio noise flags that break Stytch sign-in,
and installs 1Password and OpenCode Browse through Helium's extension proxy.
Quit Helium first; --skip-running defers the profile changes while it runs.`;

const object = (value: Schema.Json | undefined, label: string) =>
  Schema.decodeUnknownEffect(JsonObject)(value ?? {}).pipe(
    Effect.catch(() => fail(`${label} must be a JSON object`)),
  );

const readJson = Effect.fnUntraced(function* (path: string) {
  const fs = yield* FileSystem.FileSystem;
  const exists = yield* fs.exists(path);

  const data = yield* Schema.decodeEffect(Schema.fromJsonString(JsonObject))(
    exists ? yield* fs.readFileString(path) : "{}",
  ).pipe(Effect.catch(() => fail(`${path} must hold a JSON object`)));

  return { data, mode: exists ? (yield* fs.stat(path)).mode & 0o777 : 0o600 };
});

type Update = { readonly path: string; readonly contents: string; readonly mode: number };

const profileUpdate = Effect.fnUntraced(function* (path: string) {
  const { data, mode } = yield* readJson(path);
  const helium = yield* object(data.helium, `${path} "helium"`);
  const browser = yield* object(helium.browser, `${path} "helium.browser"`);

  if (browser.layout === verticalLayout) {
    return Option.none<Update>();
  }

  const contents = JSON.stringify({
    ...data,
    helium: { ...helium, browser: { ...browser, layout: verticalLayout } },
  });

  return Option.some({ path, contents, mode });
});

const localStateUpdate = Effect.fnUntraced(function* (path: string) {
  const { data, mode } = yield* readJson(path);
  const browser = yield* object(data.browser, `${path} "browser"`);

  const flags = yield* Schema.decodeUnknownEffect(Schema.Array(Schema.Json))(
    browser.enabled_labs_experiments ?? [],
  ).pipe(Effect.catch(() => fail(`${path} "browser.enabled_labs_experiments" must be an array`)));

  if (disabledFlags.every((flag) => flags.includes(flag))) {
    return Option.none<Update>();
  }

  const names = new Set(disabledFlags.map((flag) => flag.split("@")[0]));
  const kept = flags.filter((flag) => !Predicate.isString(flag) || !names.has(flag.split("@")[0]));

  const contents = JSON.stringify({
    ...data,
    browser: { ...browser, enabled_labs_experiments: [...kept, ...disabledFlags] },
  });

  return Option.some({ path, contents, mode });
});

const profilePaths = Effect.fnUntraced(function* (root: string) {
  const fs = yield* FileSystem.FileSystem;
  const paths: Array<string> = [];

  if (yield* fs.exists(root)) {
    for (const name of yield* fs.readDirectory(root)) {
      if (name === "System Profile" || name === "Guest Profile") {
        continue;
      }

      if ((yield* fs.stat(join(root, name))).type !== "Directory") {
        continue;
      }

      const path = join(root, name, "Preferences");

      if (yield* fs.exists(path)) {
        paths.push(path);
      }
    }
  }

  return paths.length === 0 ? [join(root, "Default", "Preferences")] : paths.sort();
});

export const configureDefaultBrowser = Effect.fn("configureDefaultBrowser")(function* () {
  const runner = yield* CommandRunner;
  let changed = false;

  for (const scheme of browserSchemes) {
    const current = yield* runner.run("duti", ["-d", scheme], { timeoutMs: 30_000 });

    if (current.status === 0 && current.stdout.trim() === heliumBundleId) {
      continue;
    }

    const result = yield* runner.run("duti", ["-s", heliumBundleId, scheme], {
      timeoutMs: 120_000,
    });

    if (result.status !== 0) {
      return yield* fail(`duti -s ${heliumBundleId} ${scheme} exited ${result.status}`);
    }

    changed = true;
  }

  yield* Console.log(
    !changed
      ? "Helium is already the default browser"
      : "Requested Helium as the default browser; confirm the macOS prompt",
  );
});

export const configureHelium = Effect.fn("configureHelium")(function* (
  root: string,
  skipRunning = false,
) {
  const runner = yield* CommandRunner;
  const fs = yield* FileSystem.FileSystem;

  if (!process.getuid) {
    return yield* fail("Helium setup requires a Unix user");
  }

  const running = yield* runner.run("pgrep", ["-u", String(process.getuid()), "-x", "Helium"]);

  if (running.status === 0) {
    const message =
      "Quit Helium and rerun bootstrap/darwin/configure-helium.ts to apply vertical tabs, flags and extensions.";

    if (!skipRunning) {
      return yield* fail(message);
    }

    yield* Console.log(`Deferred Helium preferences: ${message}`);

    return;
  }

  if (running.status !== 1) {
    return yield* fail("Could not check whether Helium is running");
  }

  const profiles = yield* profilePaths(root);
  const updates: Array<Update> = [];

  for (const path of profiles) {
    updates.push(...Option.toArray(yield* profileUpdate(path)));
  }

  updates.push(...Option.toArray(yield* localStateUpdate(join(root, "Local State"))));

  for (const id of Object.keys(extensions)) {
    const path = join(root, "External Extensions", `${id}.json`);
    const contents = JSON.stringify({ external_update_url: extensionProxy });
    const exists = yield* fs.exists(path);

    if (exists && (yield* fs.readFileString(path)) === `${contents}\n`) {
      continue;
    }

    updates.push({ path, contents, mode: exists ? (yield* fs.stat(path)).mode & 0o777 : 0o600 });
  }

  for (const { path, contents, mode } of updates) {
    yield* writeFileAtomicEffect(path, `${contents}\n`, mode);
  }

  yield* Console.log(
    `Helium: ${updates.length} files updated, ${profiles.length} profiles checked, extensions: ${Object.values(extensions).join(", ")}`,
  );
});

if (process.argv[1] && realpathSync(process.argv[1]) === realpathSync(import.meta.filename)) {
  runMain(
    Effect.gen(function* () {
      const args = process.argv.slice(2);

      if (args.includes("-h") || args.includes("--help")) {
        yield* Console.log(usage);

        return;
      }

      if (args.length > 1 || (args.length === 1 && args[0] !== "--skip-running")) {
        yield* Console.error(usage);

        return yield* fail("unsupported arguments", 2);
      }

      if (process.platform !== "darwin") {
        return yield* fail("Helium setup requires macOS", 2);
      }

      yield* configureDefaultBrowser();
      yield* configureHelium(
        join(process.env.HOME || "", "Library/Application Support", heliumBundleId),
        args[0] === "--skip-running",
      );
    }).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices))),
  );
}
