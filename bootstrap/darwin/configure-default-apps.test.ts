import assert from "node:assert/strict";
import { Effect } from "effect";
import { test } from "vite-plus/test";
import { CommandRunner } from "../../lib/command.ts";
import type { CommandResult } from "../../lib/command.ts";
import { isCliFailure } from "../../lib/program.ts";
import { configureDefaultApps, defaultAppRules } from "./configure-default-apps.ts";
import { clearlyAppPath, clearlyBundleId } from "./install-workstation-apps.ts";

function ok(stdout = "", stderr = ""): CommandResult {
  return { status: 0, stdout, stderr };
}

const missing: CommandResult = { status: 1, stdout: "", stderr: "missing" };

function dutiQuery(bundleId: string): CommandResult {
  return ok(`App.app\n/Applications/App.app\n${bundleId}\n`);
}

function fakeMac(
  options: {
    dutiMissing?: boolean;
    clearlyInstalled?: boolean;
    initialHandlers?: Record<string, string>;
    ignoreSet?: boolean;
  } = {},
) {
  const calls: Array<Array<string>> = [];
  const handlers = new Map<string, string>(Object.entries(options.initialHandlers ?? {}));

  const runner = CommandRunner.of({
    run: (command, args = []) => {
      calls.push([command, ...args]);

      if (command === "duti") {
        if (options.dutiMissing) {
          return Effect.succeed(missing);
        }

        if (args[0] === "-V") {
          return Effect.succeed(ok("1.5.4\n"));
        }

        if (args[0] === "-x") {
          const ext = args[1] ?? "";
          const current = handlers.get(ext);

          return Effect.succeed(current ? dutiQuery(current) : missing);
        }

        if (args[0] === "-s") {
          const bundleId = args[1] ?? "";
          const target = args[2] ?? "";

          if (!options.ignoreSet) {
            if (target === ".md" || target === "net.daringfireball.markdown") {
              handlers.set("md", bundleId);
            }

            if (target === ".markdown" || target === "net.daringfireball.markdown") {
              handlers.set("markdown", bundleId);
            }
          }

          return Effect.succeed(ok());
        }
      }

      if (command === "plutil" && args.at(-1) === `${clearlyAppPath}/Contents/Info.plist`) {
        return Effect.succeed(
          options.clearlyInstalled === false
            ? missing
            : ok(JSON.stringify({ CFBundleIdentifier: clearlyBundleId })),
        );
      }

      return Effect.succeed(missing);
    },
  });

  return { calls, runner };
}

const run = <A, E>(effect: Effect.Effect<A, E, CommandRunner>, runner: CommandRunner["Service"]) =>
  Effect.runPromise(effect.pipe(Effect.provideService(CommandRunner, runner)));

test("is a no-op when markdown already opens in Clearly", async () => {
  const { calls, runner } = fakeMac({
    initialHandlers: { md: clearlyBundleId, markdown: clearlyBundleId },
  });

  await run(configureDefaultApps(true), runner);
  await run(configureDefaultApps(false), runner);

  assert.ok(!calls.some((call) => call[0] === "duti" && call[1] === "-s"));
});

test("detects drift in check mode without mutating", async () => {
  const { calls, runner } = fakeMac({
    initialHandlers: { md: "com.apple.TextEdit", markdown: clearlyBundleId },
  });

  const failure = await run(configureDefaultApps(true).pipe(Effect.flip), runner);

  assert.ok(isCliFailure(failure));
  assert.match(failure.message, /\.md/);
  assert.ok(!calls.some((call) => call[0] === "duti" && call[1] === "-s"));
});

test("sets Clearly as the default markdown handler when drifting", async () => {
  const { calls, runner } = fakeMac({
    initialHandlers: { md: "com.apple.TextEdit", markdown: "com.apple.TextEdit" },
  });

  await run(configureDefaultApps(false), runner);

  const rule = defaultAppRules[0];
  assert.ok(rule !== undefined);

  for (const target of rule.targets) {
    assert.ok(
      calls.some((call) => call.join(" ") === `duti -s ${rule.bundleId} ${target} ${rule.role}`),
    );
  }
});

test("fails when duti or Clearly is missing", async () => {
  const noDuti = fakeMac({ dutiMissing: true });
  const dutiFailure = await run(configureDefaultApps(false).pipe(Effect.flip), noDuti.runner);
  assert.ok(isCliFailure(dutiFailure));
  assert.match(dutiFailure.message, /duti is required/);

  const noApp = fakeMac({ clearlyInstalled: false });
  const appFailure = await run(configureDefaultApps(false).pipe(Effect.flip), noApp.runner);
  assert.ok(isCliFailure(appFailure));
  assert.match(appFailure.message, /Clearly is not installed/);
});

test("succeeds with a notice when macOS holds the change behind a confirmation prompt", async () => {
  const { calls, runner } = fakeMac({
    initialHandlers: { md: "com.apple.TextEdit" },
    ignoreSet: true,
  });

  await run(configureDefaultApps(false), runner);

  assert.equal(calls.filter((call) => call[0] === "duti" && call[1] === "-s").length, 1);
});
