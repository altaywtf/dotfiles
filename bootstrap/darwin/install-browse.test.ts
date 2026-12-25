import assert from "node:assert/strict";
import { Effect } from "effect";
import { test } from "vite-plus/test";
import { CommandError, CommandRunner, type CommandResult } from "../../lib/command.ts";
import { isCliFailure } from "../../lib/program.ts";
import { ensureBrowse } from "./install-browse.ts";

const sha = "a".repeat(64);
const binary = "/home/user/.local/bin/browse";

function manifest(
  overrides: { app?: string; release?: { version: string; targets: object } } = {},
) {
  return JSON.stringify({
    app: "browse",
    artifact: "cli",
    channel: "stable",
    release: {
      version: "0.5.1",
      targets: {
        "macos-arm64": {
          url: "/release/browse/files/x/opencode-browse-darwin-arm64.tgz",
          sha256: sha,
        },
      },
    },
    ...overrides,
  });
}

const ok = (stdout = ""): CommandResult => ({ status: 0, stdout, stderr: "" });

function fake(options: { installed?: boolean; manifest?: string; digest?: string } = {}) {
  const calls: Array<string> = [];

  const runner = CommandRunner.of({
    run: (command, args = []) => {
      calls.push([command, ...args].join(" "));

      if (command === binary) {
        return options.installed
          ? Effect.succeed(ok("0.5.1\n"))
          : Effect.fail(new CommandError({ command, message: "ENOENT" }));
      }

      if (command === "curl" && args.at(-1)?.endsWith("stable.json")) {
        return Effect.succeed(ok(options.manifest ?? manifest()));
      }

      if (command === "mktemp") {
        return Effect.succeed(ok("/tmp/browse-install.x\n"));
      }

      if (command === "shasum") {
        return Effect.succeed(ok(`${options.digest ?? sha}  /tmp/browse-install.x/browse.tgz\n`));
      }

      return Effect.succeed(ok());
    },
  });

  return { calls, runner };
}

const run = <A, E>(effect: Effect.Effect<A, E, CommandRunner>, runner: CommandRunner["Service"]) =>
  Effect.runPromise(effect.pipe(Effect.provideService(CommandRunner, runner)));

test("keeps an installed Browse, which updates itself", async () => {
  const { calls, runner } = fake({ installed: true });
  await run(ensureBrowse("/home/user", false, "arm64"), runner);
  await run(ensureBrowse("/home/user", true, "arm64"), runner);

  assert.ok(!calls.some((call) => call.startsWith("curl")));
});

test("check mode reports a missing Browse without downloading", async () => {
  const { calls, runner } = fake();
  const failure = await run(ensureBrowse("/home/user", true, "arm64").pipe(Effect.flip), runner);

  assert.ok(isCliFailure(failure));
  assert.match(failure.message, /not installed/);
  assert.ok(!calls.some((call) => call.startsWith("curl")));
});

test("installs the verified stable release by rename and cleans up", async () => {
  const { calls, runner } = fake();
  await run(ensureBrowse("/home/user", false, "arm64"), runner);

  assert.ok(
    calls.includes(
      "curl -fsSL --max-time 300 -o /tmp/browse-install.x/browse.tgz https://anoma.ly/release/browse/files/x/opencode-browse-darwin-arm64.tgz",
    ),
  );
  assert.ok(
    calls.includes(`install -m 755 /tmp/browse-install.x/package/bin/browse ${binary}.new`),
  );
  assert.ok(calls.includes(`mv -f ${binary}.new ${binary}`));
  assert.equal(calls.at(-1), "rm -rf /tmp/browse-install.x");
});

test("rejects a checksum mismatch, a missing target and a foreign manifest without installing", async () => {
  for (const [options, pattern] of [
    [{ digest: "b".repeat(64) }, /checksum/],
    [
      { manifest: manifest({ release: { version: "0.5.1", targets: {} } }) },
      /no macos-arm64 build/,
    ],
    [{ manifest: manifest({ app: "other" }) }, /manifest is invalid/],
  ] as const) {
    const { calls, runner } = fake(options);
    const failure = await run(ensureBrowse("/home/user", false, "arm64").pipe(Effect.flip), runner);

    assert.ok(isCliFailure(failure));
    assert.match(failure.message, pattern);
    assert.ok(!calls.some((call) => call.startsWith("install ") || call.startsWith("mv ")));
  }
});
