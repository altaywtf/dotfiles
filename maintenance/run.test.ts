import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  copyFile,
  mkdir,
  mkdtemp,
  readFile,
  realpath,
  rm,
  stat,
  utimes,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "vite-plus/test";
import type { TestContext } from "vite-plus/test";
import { appendFileSync, closeSync, lstatSync, openSync, readFileSync, writeSync } from "node:fs";
import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Effect, Exit, FileSystem, Layer, Predicate, Schema } from "effect";
import { CommandRunner } from "../lib/command.ts";
import { BoundedCommand, BoundedCommandError } from "./bounded-command.ts";
import { runUpdate } from "./run-legacy.ts";
import { dailyLog, logDirectory, rotateUpdateLog } from "./logs.ts";

const alertConfig = { botToken: "123456:secret-token", chatId: "42" };

const accepted = () => Response.json({ ok: true, result: { message_id: 1 } });

const JsonRecord = Schema.fromJsonString(Schema.Record(Schema.String, Schema.Json));

const AlertBody = Schema.fromJsonString(
  Schema.Struct({
    chat_id: Schema.String,
    text: Schema.String,
    entities: Schema.Tuple([
      Schema.Struct({
        type: Schema.Literal("bold"),
        offset: Schema.Finite,
        length: Schema.Finite,
      }),
    ]),
    disable_notification: Schema.Boolean,
  }),
);

type SentAlert = { url: string; title: string; text: string; silent: boolean };

const recordingSender = (sent: Array<SentAlert>, respond: () => Response = accepted) =>
  (async (input, init) => {
    assert.equal(init?.method, "POST");
    assert.equal(init?.redirect, "error");
    assert.ok(init?.signal);
    const body = Schema.decodeUnknownSync(AlertBody)(init?.body);
    assert.equal(body.chat_id, alertConfig.chatId);
    const [{ offset, length }] = body.entities;
    sent.push({
      url: Predicate.hasProperty(input, "url") ? input.url : String(input),
      title: body.text.slice(offset, offset + length),
      text: body.text,
      silent: body.disable_notification,
    });

    return respond();
  }) satisfies typeof fetch;

const receiptPath = (home: string) =>
  join(home, ".local/state/dotfiles/updates/software-update.json");

async function readReceipt(home: string) {
  const receipt = await readFile(receiptPath(home), "utf8");
  assert.doesNotMatch(receipt, /secret-token|secret diagnostic/);

  return Schema.decodeSync(JsonRecord)(receipt);
}

async function tempHome(
  t: TestContext,
  alerts: "configured" | "invalid" | "unconfigured" = "unconfigured",
) {
  const home = await mkdtemp(join(tmpdir(), "dotfiles-update-"));
  t.onTestFinished(() => rm(home, { recursive: true, force: true }));

  if (alerts !== "unconfigured") {
    const path = join(home, ".config/dotfiles/update-alerts.json");
    await mkdir(dirname(path), { recursive: true });
    await writeFile(path, alerts === "invalid" ? "not-json" : JSON.stringify(alertConfig), {
      mode: 0o600,
    });
  }

  return home;
}

test("installed schedules switch to the checkout launcher without node_modules", async (t) => {
  const home = await realpath(await tempHome(t));
  const checkout = join(home, "checkout with spaces");
  const runner = join(checkout, "maintenance/run.ts");
  const launcher = join(checkout, "dotfiles");
  const marker = join(checkout, "bootstrap/native/active");
  await mkdir(dirname(runner), { recursive: true });
  await mkdir(dirname(marker), { recursive: true });
  await copyFile(join(import.meta.dirname, "run.ts"), runner);
  await copyFile(
    join(import.meta.dirname, "topgrade-config.ts"),
    join(dirname(runner), "topgrade-config.ts"),
  );
  await writeFile(
    launcher,
    `#!/bin/sh
printf '%s\\n' "$$" "$PWD" "$HOME" "$0" "$@"
exit 37
`,
    { mode: 0o755 },
  );
  const args = ["software-update", "--", "/fixture command", "--config", "a * b", ""];

  const run = (argv = args) =>
    spawnSync(process.execPath, [runner, ...argv], {
      cwd: home,
      env: { HOME: home },
      encoding: "utf8",
      timeout: 5000,
    });

  await writeFile(marker, "");
  assert.equal(run(["apply"]).status, 2);
  const result = run();
  assert.equal(result.status, 37, result.stderr);
  assert.equal(result.stdout, [result.pid, home, home, launcher, ...args, ""].join("\n"));
  await writeFile(launcher, "#!/bin/sh\nkill -TERM $$\n");
  assert.equal(run().signal, "SIGTERM");

  await rm(marker);
  await writeFile(
    join(checkout, "maintenance/run-legacy.ts"),
    "export function main() { process.exitCode = 19; }",
  );
  assert.equal(run().status, 19);
});

const failureLog = `Brew (ARM): FAILED
2026-11-29T09:04:26.966Z cache-cleanup warning: pnpm store prune exited 1: Error: secret diagnostic
hygiene warning: failed: cache cleanup: pnpm store prune exited 1
hygiene warning: failed: inspect projects/app: remote default branch unavailable
―― 12:04:30 - Summary ――
Brew (ARM): OK
Host hygiene: FAILED
Managed dotfiles: FAILED
`;

function fixedCommand(
  outcome: { status: number; timedOut?: boolean; survivors?: number } | BoundedCommandError,
  log?: string,
) {
  const command = {
    executions: 0,
    service: BoundedCommand.of({
      run: () => {
        command.executions++;

        if (log) {
          appendFileSync(log, failureLog);
        }

        return outcome instanceof BoundedCommandError
          ? Effect.fail(outcome)
          : Effect.succeed({ timedOut: false, survivors: 0, ...outcome });
      },
    }),
  };

  return command;
}

const update = (home: string, command: BoundedCommand["Service"], send?: typeof fetch) =>
  runUpdate("software-update", home, "fixture", [], send).pipe(
    Effect.provideService(BoundedCommand, command),
    Effect.provide(nodeServices),
  );

async function checkReport(
  home: string,
  sent: Array<SentAlert>,
  expected: { status: number; alert: string; timedOut?: boolean; logged?: boolean },
) {
  const { status, alert, timedOut = false, logged = false } = expected;
  const receipt = await readReceipt(home);
  assert.equal(receipt.state, "finished");
  assert.equal(receipt.exitCode, status);
  assert.equal(receipt.timedOut, timedOut || undefined);
  assert.equal(receipt.alert, alert);

  const historyPath = join(
    logDirectory(home),
    `software-update-history-${new Date().toISOString().slice(0, 10)}.log`,
  );

  const history = await readFile(historyPath, "utf8");
  assert.doesNotMatch(history, /secret-token|secret diagnostic/);

  const records = history
    .trim()
    .split("\n")
    .map((line) => Schema.decodeSync(JsonRecord)(line));

  assert.equal(records.length, 2);
  assert.equal(records[0].state, "running");
  assert.equal(records[0].startedAt, receipt.startedAt);
  assert.deepEqual(records[1], receipt);
  assert.equal((await stat(historyPath)).mode & 0o777, 0o600);
  assert.equal(sent.length, status === 0 ? 0 : 1, "one attempt, never retried");

  if (status !== 0) {
    const { url, title, text, silent } = sent[0];
    assert.equal(url, `https://api.telegram.org/bot${alertConfig.botToken}/sendMessage`);
    assert.match(title, /^[^:\n]+: software-update failed$/);
    assert.ok(text.startsWith(`🔴 ${title}\n`));
    assert.equal(silent, false);
    assert.match(text, new RegExp(`exit code ${status}\\b`));
    assert.doesNotMatch(text, /secret-token|secret diagnostic/);
    assert.equal(text.includes("timed out"), timedOut);
    assert.equal(
      text.includes(
        "\nfailed steps: Host hygiene, Managed dotfiles\n- cache cleanup: pnpm store prune exited 1\n- inspect projects/app: remote default branch unavailable",
      ),
      logged,
    );
    assert.equal(
      text.includes(`\nlog: ${join(logDirectory(home), "software-update.log")}\n`),
      logged,
    );
  }
}

test.for([
  { scenario: "success", status: 0, alert: "not-needed" },
  { scenario: "failure", status: 23, alert: "sent", logged: true },
  { scenario: "timeout", status: 124, alert: "sent", timedOut: true },
  { scenario: "spawn", status: 127, alert: "sent" },
  { scenario: "invalid", status: 0, alert: "failed" },
  { scenario: "unconfigured", status: 0, alert: "not-configured" },
])("update reporting preserves $scenario without repeating the command", async (expected, t) => {
  const { scenario, status, timedOut, logged } = expected;

  const home = await tempHome(
    t,
    scenario === "invalid" || scenario === "unconfigured" ? scenario : "configured",
  );

  const command = fixedCommand(
    scenario === "spawn"
      ? new BoundedCommandError({ cause: new Error("secret diagnostic") })
      : { status, timedOut: timedOut ?? false },
    logged ? join(logDirectory(home), "software-update.log") : undefined,
  );

  const sent: Array<SentAlert> = [];
  assert.equal(
    await Effect.runPromise(update(home, command.service, recordingSender(sent))),
    status,
  );
  assert.equal(command.executions, 1);
  await checkReport(home, sent, expected);
});

test("history write failure does not prevent updates or the latest receipt", async (t) => {
  const home = await tempHome(t);
  const logs = logDirectory(home);
  await rm(logs, { recursive: true });
  await writeFile(logs, "blocks log directory");
  assert.equal(await Effect.runPromise(update(home, fixedCommand({ status: 23 }).service)), 23);
  assert.equal((await readReceipt(home)).exitCode, 23);
});

test("rotation preserves launchd's append descriptor and expires only owned dated logs", async (t) => {
  const home = await tempHome(t);
  const now = Date.parse("2026-09-08T12:00:00Z");
  const history = dailyLog(home, "software-update-history", now);
  const directory = logDirectory(home);
  const active = join(directory, "software-update.log");
  await writeFile(active, "previous run\n", { mode: 0o600 });
  await utimes(active, new Date(now), new Date(now));
  const info = lstatSync(active);

  const archive = join(
    directory,
    `software-update-${info.mtime.toISOString().replaceAll(":", "-")}.log`,
  );

  const expired = join(directory, "hygiene-2026-09-01.log");
  const retained = join(directory, "hygiene-2026-09-02.log");
  const unrelated = join(directory, "another-app-2026-09-01.log");
  await Promise.all(
    [expired, retained, unrelated].map((path) => writeFile(path, "keep unless expired\n")),
  );
  const fd = openSync(active, "a");

  try {
    rotateUpdateLog(home, "software-update", now);
    writeSync(fd, "new run\n");
  } finally {
    closeSync(fd);
  }

  assert.equal(lstatSync(active).ino, info.ino);
  assert.equal(readFileSync(active, "utf8"), "new run\n");
  assert.equal(readFileSync(archive, "utf8"), "previous run\n");
  await assert.rejects(readFile(expired), { code: "ENOENT" });
  assert.ok(await readFile(retained));
  assert.ok(await readFile(unrelated));
  assert.equal(history, join(directory, "software-update-history-2026-09-08.log"));
});

test.for([
  {
    outcome: "network",
    respond: () => {
      throw new TypeError("fetch failed");
    },
  },
  { outcome: 401, respond: () => new Response(null, { status: 401 }) },
  { outcome: 503, respond: () => Response.json({ ok: true }, { status: 503 }) },
  { outcome: "malformed", respond: () => new Response("<html>") },
  { outcome: "refused", respond: () => Response.json({ ok: false }) },
])(
  "an unconfirmed $outcome alert is not retried and stays pending for the next run",
  async ({ respond }, t) => {
    const home = await tempHome(t, "configured");
    const command = fixedCommand({ status: 23 });
    const sent: Array<SentAlert> = [];

    const execute = (reply = accepted) =>
      Effect.runPromise(update(home, command.service, recordingSender(sent, reply)));

    assert.equal(await execute(respond), 23);
    assert.equal(command.executions, 1);
    await checkReport(home, sent, { status: 23, alert: "failed" });
    assert.equal(await execute(), 23);
    assert.equal(command.executions, 2);
    assert.equal(sent.length, 2, "the next failing run delivers the pending alert");
    assert.equal((await readReceipt(home)).alert, "sent");
  },
);

test("interrupting alert delivery aborts fetch once and lets the next update run", async (t) => {
  const home = await tempHome(t, "configured");
  let sends = 0;
  let aborted = false;
  const started = Promise.withResolvers<void>();
  const controller = new AbortController();
  const command = fixedCommand({ status: 124, timedOut: true });

  const send: typeof fetch = (_input, init) =>
    new Promise((_resolve, reject) => {
      sends++;
      assert.ok(init?.signal);
      init.signal.addEventListener(
        "abort",
        () => {
          aborted = true;
          reject(new Error("aborted"));
        },
        { once: true },
      );
      started.resolve();
    });

  const completion = Effect.runPromiseExit(update(home, command.service, send), {
    signal: controller.signal,
  });

  t.onTestFinished(async () => {
    controller.abort();
    await completion;
  });
  await started.promise;
  controller.abort();
  assert.equal(Exit.isFailure(await completion), true);
  assert.equal(aborted, true);
  assert.equal(sends, 1);
  assert.equal((await readReceipt(home)).state, "running");
  assert.equal(await Effect.runPromise(update(home, command.service, async () => accepted())), 124);
  assert.equal(command.executions, 2);
});

const liveCommands = BoundedCommand.layer.pipe(
  Layer.provideMerge(CommandRunner.layer),
  Layer.provideMerge(nodeServices),
);

test("alerts follow transitions: one failure message, quiet while failing, one silent recovery", async (t) => {
  const home = await tempHome(t, "configured");
  const sent: Array<SentAlert> = [];
  const send = recordingSender(sent);

  const execute = (script: string) =>
    Effect.runPromise(
      runUpdate("software-update", home, process.execPath, ["-e", script], send).pipe(
        Effect.updateService(BoundedCommand, (bounded) => ({
          run: (command, args, options) =>
            bounded.run(command, args, { ...options, timeoutMs: 1000, termGraceMs: 100 }),
        })),
        Effect.provide(liveCommands),
      ),
    );

  const alertOf = async () => (await readReceipt(home)).alert;
  assert.equal(await execute("process.exit(0)"), 0);
  assert.equal(await alertOf(), "not-needed");
  assert.equal(await execute("setInterval(() => {}, 1000)"), 124);
  const failure = await readReceipt(home);
  assert.equal(failure.state, "finished");
  assert.equal(failure.timedOut, true);
  assert.equal(failure.survivors, undefined);
  assert.equal(failure.alert, "sent");
  assert.equal(await execute("process.exit(3)"), 3);
  assert.equal(await alertOf(), "not-needed");
  assert.equal(await execute("process.exit(0)"), 0);
  const recovery = await readReceipt(home);
  assert.equal(recovery.exitCode, 0);
  assert.equal(recovery.timedOut, undefined);
  assert.equal(recovery.alert, "sent");
  assert.equal(await execute("process.exit(0)"), 0);
  assert.equal(await alertOf(), "not-needed");
  assert.deepEqual(
    sent.map(({ title, silent }) => [title.replace(/^[^:]+: /, ""), silent]),
    [
      ["software-update failed", false],
      ["software-update recovered", true],
    ],
  );
});

for (const previous of ['{"cleanupComplete":false}', "invalid"]) {
  test(`a previous ${previous} receipt does not block the next update`, async (t) => {
    const home = await tempHome(t);
    await mkdir(dirname(receiptPath(home)), { recursive: true });
    await writeFile(receiptPath(home), previous);
    const command = fixedCommand({ status: 0 });
    assert.equal(await Effect.runPromise(update(home, command.service)), 0);
    assert.equal(command.executions, 1);
    assert.equal((await readReceipt(home)).state, "finished");
  });
}

test("surviving processes fail the update, an unavailable process list does not", async (t) => {
  const home = await tempHome(t, "configured");
  const sent: Array<SentAlert> = [];
  const send = recordingSender(sent);
  const survived = fixedCommand({ status: 0, survivors: 2 }).service;
  assert.equal(await Effect.runPromise(update(home, survived, send)), 1);
  assert.equal((await readReceipt(home)).survivors, 2);
  assert.match(sent[0]?.text ?? "", /\nprocesses still running: 2/);
  const unknown = fixedCommand({ status: 0, survivors: undefined }).service;
  assert.equal(await Effect.runPromise(update(home, unknown, send)), 0);
});

test("a command that cannot start reports 127 and the next one runs", async (t) => {
  const home = await tempHome(t);

  const execute = (command: string, args: Array<string>) =>
    Effect.runPromise(
      runUpdate("software-update", home, command, args).pipe(Effect.provide(liveCommands)),
    );

  assert.equal(await execute(join(home, "missing-executable"), []), 127);
  assert.equal(await execute(process.execPath, ["-e", "process.exit(0)"]), 0);
});

test("a failed initial receipt does not stop the update", async (t) => {
  const home = await tempHome(t);
  let rejectInitialWrite = true;
  const command = fixedCommand({ status: 0 });

  const operation = runUpdate("software-update", home, "fixture", []).pipe(
    Effect.updateService(FileSystem.FileSystem, (fs) => ({
      ...fs,
      writeFileString: (path, content, options) => {
        if (rejectInitialWrite && path.endsWith("/software-update.json")) {
          rejectInitialWrite = false;

          return fs.writeFileString(home, content, options);
        }

        return fs.writeFileString(path, content, options);
      },
    })),
    Effect.provideService(BoundedCommand, command.service),
    Effect.provide(nodeServices),
  );

  assert.equal(await Effect.runPromise(operation), 0);
  assert.equal(rejectInitialWrite, false);
  assert.equal(command.executions, 1);
  assert.equal((await readReceipt(home)).state, "finished");
});
