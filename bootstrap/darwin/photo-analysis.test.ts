import assert from "node:assert/strict";
import { test } from "vite-plus/test";
import { Effect } from "effect";
import { CommandError, CommandRunner } from "../../lib/command.ts";
import { isCliFailure } from "../../lib/program.ts";
import { checkDevboxPhotoAnalysis, disableDevboxPhotoAnalysis } from "./photo-analysis.ts";

const profiles = [
  "base",
  "base personal",
  "workstation",
  "workstation personal",
  "devbox",
  "devbox personal",
];

function run<A, E>(effect: Effect.Effect<A, E, CommandRunner>, runner: CommandRunner["Service"]) {
  return Effect.runPromise(effect.pipe(Effect.provideService(CommandRunner, runner)));
}

function launchctlRunner(status = 0, stdout = '"com.apple.photoanalysisd" => disabled') {
  const calls: Array<Array<string>> = [];

  const runner = CommandRunner.of({
    run: (command, args = []) => {
      calls.push([command, ...args]);

      return Effect.succeed({ status, stdout, stderr: "" });
    },
  });

  return { calls, runner };
}

test("Photos analysis policy reports a rejected launchctl change", async () => {
  const { runner } = launchctlRunner(5);

  const failure = await run(
    disableDevboxPhotoAnalysis("devbox", 501, false, "darwin").pipe(Effect.flip),
    runner,
  );

  assert.ok(isCliFailure(failure));
  assert.equal(failure.exitCode, 5);
});

for (const profile of profiles) {
  for (const platform of ["darwin", "linux"] as const) {
    test(`Photos preview, apply and check: ${profile} on ${platform}`, async () => {
      const { calls, runner } = launchctlRunner();
      const applies = platform === "darwin" && ["devbox", "devbox personal"].includes(profile);
      await run(disableDevboxPhotoAnalysis(profile, 501, true, platform), runner);
      assert.deepEqual(calls, []);
      await run(disableDevboxPhotoAnalysis(profile, 501, false, platform), runner);
      assert.deepEqual(
        calls.splice(0),
        applies ? [["launchctl", "disable", "gui/501/com.apple.photoanalysisd"]] : [],
      );
      await run(checkDevboxPhotoAnalysis(profile, 501, platform), runner);
      assert.deepEqual(calls, applies ? [["launchctl", "print-disabled", "gui/501"]] : []);
    });
  }
}

for (const output of [
  '"com.apple.photoanalysisd" => enabled',
  '"com.apple.photoanalysisd" => false',
  "",
  '"com.apple.photoanalysisd.other" => disabled',
]) {
  test(`Photos verification rejects drift: ${output}`, async () => {
    const { runner } = launchctlRunner(0, output);

    await assert.rejects(
      run(checkDevboxPhotoAnalysis("devbox", 501, "darwin"), runner),
      /policy drift/,
    );
  });
}

for (const failure of ["exit", "spawn"] as const) {
  test(`Photos verification fails closed on ${failure}`, async () => {
    const runner = CommandRunner.of({
      run: () =>
        failure === "spawn"
          ? Effect.fail(new CommandError({ command: "launchctl", message: "unavailable" }))
          : Effect.succeed({
              status: 1,
              stdout: '"com.apple.photoanalysisd" => disabled',
              stderr: "",
            }),
    });

    await assert.rejects(run(checkDevboxPhotoAnalysis("devbox", 501, "darwin"), runner));
  });
}

test("Photos verification rejects root without invoking launchctl", async () => {
  const runner = CommandRunner.of({
    run: () => {
      throw new Error("must not run");
    },
  });

  await assert.rejects(run(checkDevboxPhotoAnalysis("devbox", 0, "darwin"), runner), /non-root/);
});
