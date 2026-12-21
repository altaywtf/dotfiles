import assert from "node:assert/strict";
import { Effect } from "effect";
import { test } from "vite-plus/test";
import { CommandRunner } from "../../lib/command.ts";
import type { CommandResult } from "../../lib/command.ts";
import { isCliFailure } from "../../lib/program.ts";
import {
  openCodeAppPath,
  openCodeBundleId,
  openCodeDmgUrl,
  openCodeTeamId,
  ensureOpenCode,
} from "./install-workstation-apps.ts";

function ok(stdout = "", stderr = ""): CommandResult {
  return { status: 0, stdout, stderr };
}

const missing: CommandResult = { status: 1, stdout: "", stderr: "missing" };

function appInfo(id = openCodeBundleId, version = "3.3.0") {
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

        if (plist === `${openCodeAppPath}/Contents/Info.plist`) {
          return Effect.succeed(
            options.installed
              ? ok(appInfo(options.installedBundleId ?? openCodeBundleId))
              : missing,
          );
        }

        if (plist === "/tmp/opencode-install.x/mount/OpenCode.app/Contents/Info.plist") {
          return Effect.succeed(ok(appInfo(options.imageBundleId ?? openCodeBundleId)));
        }

        return Effect.succeed(missing);
      }

      if (command === "mktemp") {
        return Effect.succeed(ok("/tmp/opencode-install.x\n"));
      }

      if (command === "curl") {
        const exit = downloadExits.shift();

        return Effect.succeed(
          exit === undefined ? ok() : { status: exit, stdout: "", stderr: `curl: (${exit})` },
        );
      }

      if (command === "ls") {
        return Effect.succeed(ok("OpenCode.app\n"));
      }

      if (command === "codesign" && args[0] === "-dv") {
        return Effect.succeed(ok("", `TeamIdentifier=${options.team ?? openCodeTeamId}\n`));
      }

      return Effect.succeed(ok());
    },
  });

  return { calls, runner };
}

const run = <A, E>(effect: Effect.Effect<A, E, CommandRunner>, runner: CommandRunner["Service"]) =>
  Effect.runPromise(effect.pipe(Effect.provideService(CommandRunner, runner)));

test("skips download when OpenCode is already installed", async () => {
  const { calls, runner } = fakeMac({ installed: true });
  await run(ensureOpenCode(false), runner);
  await run(ensureOpenCode(true), runner);

  assert.ok(!calls.some((call) => call[0] === "curl"));
  assert.ok(!calls.some((call) => call[0] === "hdiutil"));
});

test("fails in check mode when OpenCode is absent", async () => {
  const { calls, runner } = fakeMac({ installed: false });
  const failure = await run(ensureOpenCode(true).pipe(Effect.flip), runner);

  assert.ok(isCliFailure(failure));
  assert.match(failure.message, /not installed/);
  assert.ok(!calls.some((call) => call[0] === "curl"));
});

test("rejects an unrelated app at /Applications/OpenCode.app", async () => {
  const { calls, runner } = fakeMac({ installed: true, installedBundleId: "com.example.other" });
  const failure = await run(ensureOpenCode(false).pipe(Effect.flip), runner);

  assert.ok(isCliFailure(failure));
  assert.match(failure.message, /unexpected bundle/);
  assert.ok(!calls.some((call) => call[0] === "curl"));
});

test("downloads, verifies, and installs OpenCode when absent", async () => {
  const { calls, runner } = fakeMac({ installed: false });
  await run(ensureOpenCode(false), runner);

  assert.ok(
    calls.some(
      (call) =>
        call.join(" ") ===
        `curl -fsSL --continue-at - --max-time 540 -o /tmp/opencode-install.x/OpenCode.dmg ${openCodeDmgUrl}`,
    ),
  );
  assert.ok(
    calls.some(
      (call) =>
        call.join(" ") ===
        `ditto /tmp/opencode-install.x/mount/OpenCode.app ${openCodeAppPath}.new`,
    ),
  );
  assert.ok(
    calls.some((call) => call.join(" ") === `mv ${openCodeAppPath}.new ${openCodeAppPath}`),
  );
  assert.ok(calls.some((call) => call[0] === "hdiutil" && call[1] === "detach"));
});

test("rejects an unsigned or wrong-team disk image without installing", async () => {
  const { calls, runner } = fakeMac({ installed: false, team: "XXXXXXXXXX" });
  const failure = await run(ensureOpenCode(false).pipe(Effect.flip), runner);

  assert.ok(isCliFailure(failure));
  assert.match(failure.message, /not signed by Anomaly/);
  assert.ok(!calls.some((call) => call[0] === "ditto"));
  assert.ok(!calls.some((call) => call[0] === "mv"));
  assert.ok(calls.some((call) => call[0] === "hdiutil" && call[1] === "detach"));
});
