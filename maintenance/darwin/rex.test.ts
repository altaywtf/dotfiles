import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { test } from "vite-plus/test";
import { Cause, Effect, Exit } from "effect";
import { CommandRunner } from "../../lib/command.ts";
import type { CommandResult } from "../../lib/command.ts";
import { isCliFailure } from "../../lib/program.ts";
import { parseLatestRelease, rexCli, rexTeamId, updateRex } from "./rex.ts";

const feed = "https://blob.superlogical.com/public/rex-app/preview-arm64/appcast.xml";

const appcast = `<?xml version="1.0" standalone="yes"?>
<rss xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle" version="2.0">
    <channel>
        <title>Rex Beta</title>
        <item>
            <title>0.1.0</title>
            <sparkle:version>2165</sparkle:version>
            <enclosure url="https://blob.superlogical.com/public/rex-app/preview-arm64/Rex-0.1.0-2165.dmg" length="48053595" type="application/octet-stream" sparkle:edSignature="lpAY=="/>
        </item>
        <item>
            <title>0.1.0</title>
            <sparkle:version>2181</sparkle:version>
            <enclosure url="https://blob.superlogical.com/public/rex-app/preview-arm64/Rex-0.1.0-2181.dmg" length="48072050" type="application/octet-stream" sparkle:edSignature="Te4k=="/>
        </item>
    </channel>
</rss>`;

const latestUrl = "https://blob.superlogical.com/public/rex-app/preview-arm64/Rex-0.1.0-2181.dmg";

function info(build: number, id = "com.superlogical.rex") {
  return JSON.stringify({
    CFBundleIdentifier: id,
    CFBundleVersion: String(build),
    SUFeedURL: feed,
  });
}

function ok(stdout = "", stderr = ""): CommandResult {
  return { status: 0, stdout, stderr };
}

const missing: CommandResult = { status: 1, stdout: "", stderr: "missing" };

const download = `curl -fsSL --continue-at - --max-time 540 -o /tmp/rex-update.x/rex.dmg ${latestUrl}`;
const swap = "mv /Applications/Rex.app.new /Applications/Rex.app";
const restore = "mv /Applications/Rex.app.old /Applications/Rex.app";

function fakeMac(
  options: {
    running?: boolean;
    imageBuild?: number;
    team?: string;
    swapFails?: boolean;
    restoreFails?: boolean;
    downloadExits?: Array<number>;
    cliMissing?: boolean;
  } = {},
) {
  const calls: Array<Array<string>> = [];
  const downloadExits = [...(options.downloadExits ?? [])];

  const byPath = new Map<string, CommandResult>(
    Object.entries({
      "ls /tmp/rex-update.x/mount": ok("Rex.app\n"),
      "plutil /Applications/Rex.app/Contents/Info.plist": ok(info(2165)),
      "plutil /tmp/rex-update.x/mount/Rex.app/Contents/Info.plist": ok(
        info(options.imageBuild ?? 2181),
      ),
    }),
  );

  const byCommand = new Map<string, CommandResult>(
    Object.entries({
      pgrep: { status: options.running ? 0 : 1, stdout: "", stderr: "" },
      test: options.cliMissing ? missing : ok(),
      mktemp: ok("/tmp/rex-update.x\n"),
    }),
  );

  const runner = CommandRunner.of({
    run: (command, args = []) => {
      calls.push([command, ...args]);
      const key = `${command} ${args.at(-1) ?? ""}`;

      const downloadExit =
        command === "curl" && args.includes("-o") ? downloadExits.shift() : undefined;

      const result =
        (downloadExit === undefined
          ? undefined
          : { status: downloadExit, stdout: "", stderr: `curl: (${downloadExit}) failed` }) ??
        (options.swapFails && [command, ...args].join(" ") === swap ? missing : undefined) ??
        (options.restoreFails && [command, ...args].join(" ") === restore
          ? { ...missing, stderr: "restore denied" }
          : undefined) ??
        byPath.get(key) ??
        byCommand.get(command) ??
        (command === "ls" ? missing : undefined) ??
        (command === "curl" && !args.includes("-o") ? ok(appcast) : undefined) ??
        (command === "codesign" && args[0] === "-dv"
          ? ok("", `TeamIdentifier=${options.team ?? rexTeamId}\n`)
          : ok());

      return Effect.succeed(result);
    },
  });

  return { calls, runner };
}

const run = <A, E>(effect: Effect.Effect<A, E, CommandRunner>, runner: CommandRunner["Service"]) =>
  Effect.runPromise(effect.pipe(Effect.provideService(CommandRunner, runner)));

const commands = (calls: Array<Array<string>>) => calls.map((call) => call.slice(0, 2).join(" "));

test("the newest appcast release wins regardless of order", () => {
  assert.deepEqual(parseLatestRelease(appcast), { build: 2181, url: latestUrl });
  assert.equal(parseLatestRelease("<rss></rss>"), undefined);
});

test("a stopped, outdated Rex is replaced with the verified newer build", async () => {
  const { calls, runner } = fakeMac();
  await run(updateRex(true), runner);

  assert.ok(calls.some((call) => call.join(" ") === download));
  assert.ok(
    calls.some(
      (call) =>
        call.join(" ") === "ditto /tmp/rex-update.x/mount/Rex.app /Applications/Rex.app.new",
    ),
  );
  assert.ok(calls.some((call) => call.join(" ") === swap));
  assert.ok(
    commands(calls).indexOf("hdiutil detach") >
      commands(calls).indexOf("mv /Applications/Rex.app.new"),
  );
});

test("an interrupted download resumes and a hard failure stops", async () => {
  const resumed = fakeMac({ downloadExits: [28, 56] });
  await run(updateRex(true), resumed.runner);
  const lines = resumed.calls.map((call) => call.join(" "));

  assert.equal(lines.filter((line) => line === download).length, 3);
  assert.ok(lines.includes(swap));

  const refused = fakeMac({ downloadExits: [22] });
  const failure = await run(updateRex(true).pipe(Effect.flip), refused.runner);

  assert.ok(isCliFailure(failure));
  assert.equal(failure.exitCode, 1);
  assert.equal(refused.calls.filter((call) => call.join(" ") === download).length, 1);
});

test("a running Rex is left to its own updater", async () => {
  const { calls, runner } = fakeMac({ running: true });
  await run(updateRex(true), runner);

  assert.ok(!commands(calls).includes("hdiutil attach"));
});

test("check mode never installs", async () => {
  const { calls, runner } = fakeMac();
  await run(updateRex(false), runner);

  assert.ok(!commands(calls).includes("mktemp -d"));
});

for (const [name, options] of [
  ["another team's signature", { team: "XXXXXXXXXX" }],
  ["a build other than the feed's", { imageBuild: 2100 }],
] as const) {
  test(`an image with ${name} is rejected and the installed app kept`, async () => {
    const { calls, runner } = fakeMac(options);
    const failure = await run(updateRex(true).pipe(Effect.flip), runner);

    assert.ok(isCliFailure(failure));
    assert.ok(!calls.some((call) => call.join(" ") === "rm -rf /Applications/Rex.app"));
    assert.ok(!calls.some((call) => call[0] === "mv"));
    assert.ok(commands(calls).includes("hdiutil detach"));
  });
}

test("a failed swap puts the installed app back", async () => {
  const { calls, runner } = fakeMac({ swapFails: true });
  const failure = await run(updateRex(true).pipe(Effect.flip), runner);
  const lines = calls.map((call) => call.join(" "));

  assert.ok(isCliFailure(failure));
  assert.ok(lines.indexOf(restore) > lines.indexOf(swap));
  assert.ok(!lines.includes("rm -rf /Applications/Rex.app.old"));
});

test("interrupt after backup leaves a live app", async ({ onTestFinished }) => {
  const dir = mkdtempSync(join(tmpdir(), "rex-swap-"));
  onTestFinished(() => rmSync(dir, { recursive: true, force: true }));
  const live = join(dir, "Rex.app");
  writeFileSync(live, "installed");
  writeFileSync(`${live}.new`, "verified");
  const mac = fakeMac();

  const runner = CommandRunner.of({
    run: (command, args = [], options) => {
      if (command !== "mv") {
        return mac.runner.run(command, args, options);
      }

      return Effect.withFiberSucceed((fiber) => {
        const [from, to] = args;
        assert.ok(from && to);
        renameSync(join(dir, basename(from)), join(dir, basename(to)));

        if (to.endsWith(".old")) {
          fiber.interruptUnsafe();
        }

        return ok();
      });
    },
  });

  const exit = await Effect.runPromiseExit(
    updateRex(true).pipe(Effect.provideService(CommandRunner, runner)),
  );

  assert.ok(Exit.isFailure(exit) && Cause.hasInterruptsOnly(exit.cause));
  assert.equal(readFileSync(live, "utf8"), "verified");
});

test("reports both failures and preserves the backup when restore fails", async () => {
  const { runner, calls } = fakeMac({ swapFails: true, restoreFails: true });
  const failure = await run(updateRex(true).pipe(Effect.flip), runner);
  assert.match(failure.message, /missing/);
  assert.match(failure.message, /restore denied/);
  assert.match(failure.message, /Rex\.app\.old/);
  assert.ok(!calls.some((args) => args.join(" ") === "rm -rf /Applications/Rex.app.old"));
});

const terminfoSetup = `${rexCli} terminfo setup --color never`;

test("terminfo setup runs on every apply and never in check mode", async () => {
  for (const running of [false, true]) {
    const { calls, runner } = fakeMac({ running });
    await run(updateRex(true), runner);

    assert.equal(calls.at(-1)?.join(" "), terminfoSetup);
  }

  const checked = fakeMac();
  await run(updateRex(false), checked.runner);
  assert.ok(!checked.calls.some((call) => call.join(" ") === terminfoSetup));

  const unopened = fakeMac({ cliMissing: true });
  await run(updateRex(true), unopened.runner);
  assert.ok(!unopened.calls.some((call) => call[0] === rexCli));
});
