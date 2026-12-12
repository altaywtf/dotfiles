import assert from "node:assert/strict";
import { Effect } from "effect";
import { test } from "vite-plus/test";
import { CommandRunner } from "../../lib/command.ts";
import type { CommandResult } from "../../lib/command.ts";
import { isCliFailure } from "../../lib/program.ts";
import {
  clearlyAppPath,
  clearlyBundleId,
  clearlyDmgUrl,
  clearlyTeamId,
  ensureClearly,
} from "./install-workstation-apps.ts";

function ok(stdout = "", stderr = ""): CommandResult {
  return { status: 0, stdout, stderr };
}

const missing: CommandResult = { status: 1, stdout: "", stderr: "missing" };

function appInfo(id = clearlyBundleId, version = "3.3.0") {
  return JSON.stringify({
    CFBundleIdentifier: id,
    CFBundleShortVersionString: version,
    CFBundleVersion: "330",
  });
}

function fakeMac(
  options: {
    installed?: boolean;
    installedBundleId?: string;
    imageBundleId?: string;
    team?: string;
    downloadExits?: Array<number>;
  } = {},
) {
  const calls: Array<Array<string>> = [];
  const downloadExits = [...(options.downloadExits ?? [])];

  const runner = CommandRunner.of({
    run: (command, args = []) => {
      calls.push([command, ...args]);

      if (command === "plutil") {
        const plist = args.at(-1) ?? "";

        if (plist === `${clearlyAppPath}/Contents/Info.plist`) {
          return Effect.succeed(
            options.installed ? ok(appInfo(options.installedBundleId ?? clearlyBundleId)) : missing,
          );
        }

        if (plist === "/tmp/clearly-install.x/mount/Clearly.app/Contents/Info.plist") {
          return Effect.succeed(ok(appInfo(options.imageBundleId ?? clearlyBundleId)));
        }

        return Effect.succeed(missing);
      }

      if (command === "mktemp") {
        return Effect.succeed(ok("/tmp/clearly-install.x\n"));
      }

      if (command === "curl") {
        const exit = downloadExits.shift();

        return Effect.succeed(
          exit === undefined ? ok() : { status: exit, stdout: "", stderr: `curl: (${exit})` },
        );
      }

      if (command === "ls") {
        return Effect.succeed(ok("Clearly.app\n"));
      }

      if (command === "codesign" && args[0] === "-dv") {
        return Effect.succeed(ok("", `TeamIdentifier=${options.team ?? clearlyTeamId}\n`));
      }

      return Effect.succeed(ok());
    },
  });

  return { calls, runner };
}

const run = <A, E>(effect: Effect.Effect<A, E, CommandRunner>, runner: CommandRunner["Service"]) =>
  Effect.runPromise(effect.pipe(Effect.provideService(CommandRunner, runner)));

test("skips download when Clearly is already installed", async () => {
  const { calls, runner } = fakeMac({ installed: true });
  await run(ensureClearly(false), runner);
  await run(ensureClearly(true), runner);

  assert.ok(!calls.some((call) => call[0] === "curl"));
  assert.ok(!calls.some((call) => call[0] === "hdiutil"));
});

test("fails in check mode when Clearly is absent", async () => {
  const { calls, runner } = fakeMac({ installed: false });
  const failure = await run(ensureClearly(true).pipe(Effect.flip), runner);

  assert.ok(isCliFailure(failure));
  assert.match(failure.message, /not installed/);
  assert.ok(!calls.some((call) => call[0] === "curl"));
});

test("rejects an unrelated app at /Applications/Clearly.app", async () => {
  const { calls, runner } = fakeMac({ installed: true, installedBundleId: "com.example.other" });
  const failure = await run(ensureClearly(false).pipe(Effect.flip), runner);

  assert.ok(isCliFailure(failure));
  assert.match(failure.message, /unexpected bundle/);
  assert.ok(!calls.some((call) => call[0] === "curl"));
});

test("downloads, verifies, and installs Clearly when absent", async () => {
  const { calls, runner } = fakeMac({ installed: false });
  await run(ensureClearly(false), runner);

  assert.ok(
    calls.some(
      (call) =>
        call.join(" ") ===
        `curl -fsSL --continue-at - --max-time 540 -o /tmp/clearly-install.x/Clearly.dmg ${clearlyDmgUrl}`,
    ),
  );
  assert.ok(
    calls.some(
      (call) =>
        call.join(" ") === `ditto /tmp/clearly-install.x/mount/Clearly.app ${clearlyAppPath}.new`,
    ),
  );
  assert.ok(calls.some((call) => call.join(" ") === `mv ${clearlyAppPath}.new ${clearlyAppPath}`));
  assert.ok(calls.some((call) => call[0] === "hdiutil" && call[1] === "detach"));
});

test("rejects an unsigned or wrong-team disk image without installing", async () => {
  const { calls, runner } = fakeMac({ installed: false, team: "XXXXXXXXXX" });
  const failure = await run(ensureClearly(false).pipe(Effect.flip), runner);

  assert.ok(isCliFailure(failure));
  assert.match(failure.message, /not signed by Clearly/);
  assert.ok(!calls.some((call) => call[0] === "ditto"));
  assert.ok(!calls.some((call) => call[0] === "mv"));
  assert.ok(calls.some((call) => call[0] === "hdiutil" && call[1] === "detach"));
});
