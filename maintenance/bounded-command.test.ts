import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { spawn } from "node:child_process";
import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Effect, Exit, Layer, Schema } from "effect";
import { test } from "vite-plus/test";
import type { TestContext } from "vite-plus/test";
import { CommandRunner } from "../lib/command.ts";
import { processAlive } from "../lib/lock.ts";
import { waitForPid } from "../verify/pid-fixture.ts";
import { BoundedCommand } from "./bounded-command.ts";
import type { BoundedCommandOptions } from "./bounded-command.ts";

type Runner = Parameters<typeof CommandRunner.of>[0];

const bounded = (
  command: string,
  args: ReadonlyArray<string>,
  options: BoundedCommandOptions,
  wrap: (real: Runner) => Runner = (real) => real,
) =>
  Effect.gen(function* () {
    const real = yield* CommandRunner;

    return yield* Effect.gen(function* () {
      return yield* (yield* BoundedCommand).run(command, args, options);
    }).pipe(
      Effect.provide(BoundedCommand.layer),
      Effect.provideService(CommandRunner, CommandRunner.of(wrap(real))),
    );
  }).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

const execute = (script: string, options: BoundedCommandOptions, wrap?: (real: Runner) => Runner) =>
  bounded(process.execPath, ["-e", script], options, wrap);

async function diagnostics(t: TestContext, prefix = "dotfiles-bounded-") {
  const directory = await mkdtemp(join(tmpdir(), prefix));
  t.onTestFinished(() => rm(directory, { recursive: true, force: true }));

  return join(directory, "diagnostics");
}

const clean = { timedOut: false, diagnosticPath: undefined, survivors: 0 };

const Diagnostic = Schema.fromJsonString(
  Schema.Struct({ processes: Schema.Array(Schema.Struct({ pid: Schema.Finite })) }),
);

const SampledDiagnostic = Schema.fromJsonString(
  Schema.Struct({
    processes: Schema.Array(Schema.Struct({ pid: Schema.Finite })),
    stacks: Schema.Array(Schema.Struct({ pid: Schema.Finite, callGraph: Schema.String })),
  }),
);

const samplePath = "/usr/bin/sample";
const callGraph = "Call graph:\n    1 Thread_1\n\n";
const sampleReport = `Analysis of sampling node\n${callGraph}Binary Images:\n    0x1 - 0x2 node\n`;

const untilWorkerExits = `setInterval(()=>{try{process.kill(${process.pid},0)}catch{process.exit(0)}},500)`;

const childScript = (path: string) =>
  `require('node:fs').writeFileSync(${JSON.stringify(path)},String(process.pid)); process.on('SIGTERM',()=>{}); ${untilWorkerExits}`;

const treeScript = (path: string) => `
require('node:child_process').spawn(process.execPath,['-e',${JSON.stringify(childScript(path))}],{detached:true,stdio:'ignore'}).unref();
process.on('SIGTERM',()=>{}); ${untilWorkerExits};
`;

for (const status of [0, 23]) {
  test(`bounded updates preserve exit ${status}`, async (t) => {
    const diagnosticDirectory = await diagnostics(t);
    assert.deepEqual(
      await Effect.runPromise(
        execute(`process.exit(${status})`, { diagnosticDirectory, timeoutMs: 2000 }),
      ),
      { status, ...clean },
    );
  });
}

test("a command that exits normally leaves no process of its group behind", async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "dotfiles-bounded-"));
  const pidFile = join(directory, "child.pid");
  t.onTestFinished(() => rm(directory, { recursive: true, force: true }));

  const script = `
require('node:child_process').spawn(process.execPath,['-e',${JSON.stringify(childScript(pidFile))}],{stdio:'ignore'}).unref();
setInterval(()=>{if(require('node:fs').existsSync(${JSON.stringify(pidFile)}))process.exit(0)},20);
`;

  const result = await Effect.runPromise(
    execute(script, {
      diagnosticDirectory: join(directory, "diagnostics"),
      timeoutMs: 10_000,
      termGraceMs: 200,
    }),
  );

  assert.deepEqual(result, { status: 0, ...clean });
  assert.equal(processAlive(await waitForPid(pidFile)), false);
});

for (const diagnosticFailure of [false, true]) {
  test(`timeout cleans a detached TERM-resistant child with diagnostics ${diagnosticFailure ? "unavailable" : "available"}`, async (t) => {
    const directory = await mkdtemp(join(tmpdir(), "dotfiles-bounded-"));
    const pidFile = join(directory, "child.pid");
    const diagnosticDirectory = join(directory, "diagnostics");

    if (diagnosticFailure) {
      await writeFile(diagnosticDirectory, "blocked");
    }

    const unrelated = spawn(process.execPath, ["-e", untilWorkerExits], {
      stdio: "ignore",
    });

    t.onTestFinished(async () => {
      unrelated.kill("SIGKILL");
      await waitForPid(pidFile)
        .then((pid) => process.kill(pid, "SIGKILL"))
        .catch(() => false);
      await rm(directory, { recursive: true, force: true });
    });

    const completion = Effect.runPromise(
      execute(
        treeScript(pidFile),
        { diagnosticDirectory, timeoutMs: 700, termGraceMs: 50 },
        (real) => ({
          run: (command, args, options) =>
            command === samplePath
              ? Effect.succeed({ status: 0, stdout: sampleReport, stderr: "" })
              : real.run(command, args, options),
        }),
      ),
    );

    const child = await waitForPid(pidFile);
    const result = await completion;
    assert.equal(result.status, 124);
    assert.equal(result.timedOut, true);
    assert.equal(result.survivors, 0);
    assert.equal(processAlive(child), false);
    assert.equal(unrelated.exitCode, null);
    assert.ok(unrelated.pid && processAlive(unrelated.pid));

    if (diagnosticFailure) {
      assert.equal(result.diagnosticPath, undefined);
    } else {
      assert.ok(result.diagnosticPath);
      const content = await readFile(result.diagnosticPath, "utf8");
      assert.ok(Schema.decodeSync(Diagnostic)(content).processes.some((row) => row.pid === child));
      assert.doesNotMatch(content, /setInterval|SIGTERM|child.pid|PATH=/);

      if (process.platform === "darwin") {
        const { stacks } = Schema.decodeSync(SampledDiagnostic)(content);
        assert.ok(stacks.some((stack) => stack.pid === child));
        assert.ok(stacks.every((stack) => stack.callGraph === callGraph));
      }

      assert.equal((await stat(result.diagnosticPath)).mode & 0o777, 0o600);
    }

    const next = await Effect.runPromise(
      execute("process.exit(0)", { diagnosticDirectory, timeoutMs: 2000 }),
    );

    assert.equal(next.status, 0);
  });
}

test.runIf(process.platform === "darwin")(
  "a stack capture cut off by its deadline keeps the process list",
  async (t) => {
    const directory = await mkdtemp(join(tmpdir(), "dotfiles-bounded-"));
    const pidFile = join(directory, "child.pid");
    t.onTestFinished(() => rm(directory, { recursive: true, force: true }));
    const captures: Array<ReadonlyArray<string>> = [];

    const result = await Effect.runPromise(
      execute(
        childScript(pidFile),
        { diagnosticDirectory: join(directory, "diagnostics"), timeoutMs: 700, termGraceMs: 50 },
        (real) => ({
          run: (command, args = [], options) => {
            if (command !== samplePath) {
              return real.run(command, args, options);
            }

            captures.push(args);

            return real.run(command, args, { ...options, timeoutMs: 100 });
          },
        }),
      ),
    );

    const child = await waitForPid(pidFile);
    assert.equal(result.survivors, 0);
    assert.ok(result.diagnosticPath);

    const diagnostic = Schema.decodeSync(SampledDiagnostic)(
      await readFile(result.diagnosticPath, "utf8"),
    );

    assert.ok(diagnostic.processes.some((row) => row.pid === child));
    assert.deepEqual(diagnostic.stacks, []);

    const [pid, ...options] = captures[0] ?? [];
    assert.equal(pid, String(child));

    const report = await Effect.runPromise(
      Effect.gen(function* () {
        return yield* (yield* CommandRunner).run(samplePath, [String(process.pid), ...options]);
      }).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices))),
    );

    assert.equal(report.status, 0, report.stderr);
    assert.match(report.stdout, /^Call graph:$[^]*^Binary Images:$/m);
  },
);

test("cancellation cleans a detached child before returning", async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "dotfiles-bounded-"));
  const pidFile = join(directory, "child.pid");
  const controller = new AbortController();

  const completion = Effect.runPromiseExit(
    execute(treeScript(pidFile), {
      diagnosticDirectory: join(directory, "diagnostics"),
      timeoutMs: 10_000,
      termGraceMs: 50,
    }),
    { signal: controller.signal },
  );

  t.onTestFinished(async () => {
    controller.abort();
    await completion;
    await waitForPid(pidFile)
      .then((pid) => process.kill(pid, "SIGKILL"))
      .catch(() => false);
    await rm(directory, { recursive: true, force: true });
  });
  const child = await waitForPid(pidFile);
  await delay(100);
  controller.abort();
  assert.equal(Exit.isFailure(await completion), true);
  assert.equal(processAlive(child), false);
});

const invalidRow = () => Effect.succeed({ status: 0, stdout: "invalid process row", stderr: "" });

test("an unavailable process list still stops the process group", async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "dotfiles-bounded-"));
  const pidFile = join(directory, "child.pid");
  t.onTestFinished(() => rm(directory, { recursive: true, force: true }));

  const result = await Effect.runPromise(
    execute(
      childScript(pidFile),
      { diagnosticDirectory: join(directory, "diagnostics"), timeoutMs: 1000, termGraceMs: 10 },
      () => ({ run: invalidRow }),
    ),
  );

  assert.deepEqual(result, {
    status: 124,
    timedOut: true,
    diagnosticPath: undefined,
    survivors: undefined,
  });
  assert.equal(processAlive(await waitForPid(pidFile)), false);
});

test("a process list cut off by its deadline is not trusted", async (t) => {
  const result = await Effect.runPromise(
    execute(
      "process.exit(0)",
      { diagnosticDirectory: await diagnostics(t), timeoutMs: 2000 },
      (real) => ({
        run: (command, args, options) =>
          real
            .run(command, args, options)
            .pipe(Effect.map((result) => ({ ...result, status: 124 }))),
      }),
    ),
  );

  assert.deepEqual(result, { status: 0, ...clean, survivors: undefined });
});

test("a transient process list failure is retried", async (t) => {
  let first = true;

  const result = await Effect.runPromise(
    execute(
      "process.exit(0)",
      { diagnosticDirectory: await diagnostics(t), timeoutMs: 2000 },
      (real) => ({
        run: (command, args, options) =>
          Effect.suspend(() => {
            if (command !== "/bin/ps" || !first) {
              return real.run(command, args, options);
            }

            first = false;

            return invalidRow();
          }),
      }),
    ),
  );

  assert.deepEqual(result, { status: 0, ...clean });
});

test("a system account reported with a negative UID does not invalidate the update inventory", async (t) => {
  const result = await Effect.runPromise(
    execute(
      "setTimeout(() => {}, 100)",
      { diagnosticDirectory: await diagnostics(t), timeoutMs: 2000 },
      (real) => ({
        run: (command, args, options) =>
          real.run(command, args, options).pipe(
            Effect.map((result) =>
              command === "/bin/ps"
                ? {
                    ...result,
                    stdout: `${result.stdout.trimEnd()}\n999999 1 999999 -2 Sun Sep 20 10:53:05 2026 S 0.0\n`,
                  }
                : result,
            ),
          ),
      }),
    ),
  );

  assert.equal(result.status, 0);
  assert.equal(result.survivors, 0);
});
