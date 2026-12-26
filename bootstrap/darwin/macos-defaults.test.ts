import { Effect, Exit } from "effect";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { resolve } from "node:path";
import { test } from "vite-plus/test";
import { CommandRunner } from "../../lib/command.ts";
import { checkMacosDefaults } from "./macos-defaults.ts";

const repoRoot = resolve(import.meta.dirname, "../..");
const skip = process.platform !== "darwin";

const status = (args: ReadonlyArray<string>) =>
  spawnSync("mise", ["-C", repoRoot, ...args, "bootstrap", "macos", "defaults", "status"], {
    encoding: "utf8",
    env: { ...process.env, MISE_TRUSTED_CONFIG_PATHS: repoRoot },
  });

const check = (exitCode: number, stdout: string) =>
  Effect.runPromiseExit(
    checkMacosDefaults("spotlight").pipe(
      Effect.provideService(CommandRunner, {
        run: () => Effect.succeed({ status: exitCode, stdout, stderr: "" }),
      }),
    ),
  );

test("the check fails on drift and when mise loads no settings", { skip }, async () => {
  const loaded = status(["-E", "spotlight"]).stdout;
  const unloaded = status([]);
  assert.equal(unloaded.status, 0, unloaded.stderr);

  assert.ok(Exit.isSuccess(await check(0, loaded)));
  assert.ok(Exit.isFailure(await check(1, loaded)));
  assert.ok(Exit.isFailure(await check(0, unloaded.stdout)));
});

test("only the personal desktop pins Helium and Ghostty", { skip }, () => {
  assert.match(status(["-E", "desktop"]).stdout, /persistent-apps\s+\[\]/);
  const personal = status(["-E", "desktop,personal-desktop"]);
  assert.equal(personal.status, 0, personal.stderr);
  assert.match(
    personal.stdout,
    /persistent-apps\s+\["\/Applications\/Helium.app","\/Applications\/Ghostty.app"\]/,
  );
  assert.match(personal.stdout, /show-recents\s+false/);
});

for (const [baseline, expected] of [
  ["spotlight", ["indexing"]],
  [
    "desktop",
    [
      "autohide",
      "tilesize",
      "show-recents",
      "persistent-apps",
      "persistent-others",
      "recent-apps",
      "CreateDesktop",
      "HideDesktop",
      "StandardHideWidgets",
      "StageManagerHideWidgets",
    ],
  ],
] as const) {
  test(`the installed mise reads every ${baseline} setting`, { skip }, () => {
    const result = status(["-E", baseline]);

    assert.equal(result.status, 0, result.stderr);
    assert.doesNotMatch(result.stderr, /WARN/);

    for (const key of expected) {
      assert.match(result.stdout, new RegExp(`\\s${key}\\s`));
    }
  });
}
