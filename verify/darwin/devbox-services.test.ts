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

for (const [name, files, loaded, exit, expected] of [
  ["accepts the system updater", [plist, receipt], [system], "Success", /example loaded/],
  ["rejects an unloaded system updater", [plist, receipt], [gui], "Failure", /is not loaded/],
  ["accepts the GUI updater", [receipt], [gui], "Success", /gui\/502.* loaded/],
  ["rejects a lost updater", [receipt], [], "Failure", /no updater is loaded/],
  ["accepts a disabled updater", [receipt, disabled], [], "Success", /not enrolled/],
  ["accepts a Mac that never enrolled", [], [], "Success", /not enrolled/],
] satisfies ReadonlyArray<[string, Array<string>, Array<string>, "Success" | "Failure", RegExp]>) {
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

    const [outcome, message] = await Effect.runPromise(
      checkUpdater("/Users/example", 502, "example").pipe(
        Effect.match({
          onFailure: (error) => ["Failure", error.message] as const,
          onSuccess: (message) => ["Success", message] as const,
        }),
        Effect.provideService(CommandRunner, runner),
        Effect.provideService(FileSystem.FileSystem, fs),
      ),
    );

    assert.equal(outcome, exit);
    assert.match(message, expected);
  });
}
