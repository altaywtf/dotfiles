import assert from "node:assert/strict";
import { Effect, FileSystem } from "effect";
import { test } from "vite-plus/test";
import { CommandRunner } from "../../lib/command.ts";
import { checkUpdater } from "./devbox-services.ts";

const plist = "/Library/LaunchDaemons/local.dotfiles.software-update.example.plist";
const receipt = "/Users/example/.local/state/dotfiles/updates/software-update.json";
const disabled = "/Users/example/.local/state/dotfiles/updates/software-update.disabled";
const system = "system/local.dotfiles.software-update.example";
const gui = "gui/502/local.dotfiles.software-update";

for (const [name, files, loaded, expected] of [
  ["accepts the system updater", [plist, receipt], [system], /example loaded/],
  ["rejects an unloaded system updater", [plist, receipt], [gui], /is not loaded/],
  ["accepts the GUI updater", [receipt], [gui], /gui\/502.* loaded/],
  ["rejects a lost updater", [receipt], [], /no updater is loaded/],
  ["accepts a disabled updater", [receipt, disabled], [], /not enrolled/],
  ["accepts a Mac that never enrolled", [], [], /not enrolled/],
] satisfies ReadonlyArray<[string, Array<string>, Array<string>, RegExp]>) {
  test(`devbox services ${name}`, async () => {
    const runner = CommandRunner.of({
      run: (command, args = []) =>
        Effect.succeed({
          status: command.endsWith("launchctl") && !loaded.includes(args[1] ?? "") ? 113 : 0,
          stdout: "root:wheel:644\n",
          stderr: "",
        }),
    });

    const fs = FileSystem.makeNoop({ exists: (path) => Effect.succeed(files.includes(path)) });

    const outcome = await Effect.runPromise(
      checkUpdater("/Users/example", 502, "example", "local.dotfiles").pipe(
        Effect.match({ onFailure: (error) => error.message, onSuccess: (message) => message }),
        Effect.provideService(CommandRunner, runner),
        Effect.provideService(FileSystem.FileSystem, fs),
      ),
    );

    assert.match(outcome, expected);
  });
}
