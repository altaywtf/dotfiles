#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Console, Effect, FileSystem, Layer, Option, Schema } from "effect";
import { join, resolve } from "node:path";
import { CommandRunner, runCommand } from "../../lib/command.ts";
import { launchdLabel, resolveLaunchdNamespaceContract } from "../../lib/darwin/launchd.ts";
import { CliFailure, fail, runMain } from "../../lib/program.ts";
import { devboxConfigPath, parseDevboxConfig } from "../../lib/devbox-config.ts";

const home = process.env.HOME || "";
const configPath = devboxConfigPath();
const Config = Schema.Struct({ DEVBOX_USER: Schema.optional(Schema.NonEmptyString) });

const run = runCommand;

const readConfig = Effect.fn("readDevboxVerificationConfig")(function* () {
  yield* Console.log("\n## local devbox config");
  const fs = yield* FileSystem.FileSystem;
  const info = yield* fs.stat(configPath).pipe(Effect.option);

  if (Option.isNone(info)) {
    yield* Console.log(`ok optional ${configPath} is absent; using defaults`);

    return {};
  }

  if (info.value.type !== "File" || (info.value.mode & 0o777) !== 0o600) {
    return yield* fail(`${configPath} must have mode 0600`);
  }

  const values = Object.fromEntries(parseDevboxConfig(yield* fs.readFileString(configPath), home));

  const config = yield* Schema.decodeEffect(Config)(values).pipe(
    Effect.mapError(
      (error) =>
        new CliFailure({ exitCode: 1, message: `invalid ${configPath}: ${error.message}` }),
    ),
  );

  yield* Console.log(`ok ${configPath} mode 600`);

  return config;
});

export const checkUpdater = Effect.fn("checkUpdater")(function* (
  home: string,
  uid: number,
  user: string,
  namespace: string,
) {
  const fs = yield* FileSystem.FileSystem;
  const label = launchdLabel("software-update", user, namespace);
  const plist = `/Library/LaunchDaemons/${label}.plist`;

  if (yield* fs.exists(plist)) {
    const stat = yield* run("/usr/bin/stat", ["-f", "%Su:%Sg:%Lp", plist]);

    if (stat.status !== 0 || stat.stdout.trim() !== "root:wheel:644") {
      return yield* fail(`${label} plist must be root:wheel mode 0644`);
    }

    if ((yield* run("/bin/launchctl", ["print", `system/${label}`])).status !== 0) {
      return yield* fail(`${label} is not loaded`);
    }

    return `ok ${label} loaded`;
  }

  const service = `gui/${uid}/local.dotfiles.software-update`;

  if ((yield* run("/bin/launchctl", ["print", service])).status === 0) {
    return `ok ${service} loaded`;
  }

  const updates = join(home, ".local/state/dotfiles/updates");

  if (
    (yield* fs.exists(join(updates, "software-update.json"))) &&
    !(yield* fs.exists(join(updates, "software-update.disabled")))
  ) {
    return yield* fail(
      "software updates ran here before, but no updater is loaded; re-enroll it or run mise run maintenance:disable",
    );
  }

  return "ok software updates are not enrolled";
});

const program = Effect.gen(function* () {
  const args = process.argv.slice(2);

  if (args.length === 1 && (args[0] === "-h" || args[0] === "--help")) {
    yield* Console.log("Usage:\n  verify/darwin/devbox-services.ts");

    return;
  }

  if (args.length > 0) {
    return yield* fail(`unknown argument: ${args[0]}`, 2);
  }

  const config = yield* readConfig();
  const user = config.DEVBOX_USER || process.env.DEVBOX_USER || process.env.USER || "";

  if (!/^[A-Za-z0-9._-]+$/.test(user)) {
    return yield* fail(`unsupported DEVBOX_USER: ${user}`);
  }

  yield* Console.log("\n## managed launchd daemons");

  const namespace = yield* resolveLaunchdNamespaceContract(
    process.env.DOTFILES_LAUNCHD_NAMESPACE || "",
    join(home, ".config/dotfiles/launchd-namespace"),
    process.getuid?.(),
  );

  yield* Console.log(yield* checkUpdater(home, process.getuid?.() ?? -1, user, namespace));
  yield* Console.log("\ndevbox verification ok");
}).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

if (process.argv[1] && import.meta.filename === resolve(process.argv[1])) {
  runMain(program);
}
