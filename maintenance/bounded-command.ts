import { Clock, Context, Effect, Layer, Option, Schedule, Schema } from "effect";
import { ChildProcess, ChildProcessSpawner } from "effect/process";
import { lstatSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { writeFileAtomic } from "../lib/atomic-write.ts";
import { CommandRunner } from "../lib/command.ts";

export class BoundedCommandError extends Schema.TaggedError<
  BoundedCommandError,
  { readonly brand: unique symbol }
>()("BoundedCommandError", { cause: Schema.Defect() }) {}

export type BoundedCommandOptions = {
  readonly diagnosticDirectory: string;
  readonly timeoutMs?: number;
  readonly termGraceMs?: number;
};

export type BoundedCommandResult = {
  readonly status: number;
  readonly timedOut: boolean;
  readonly diagnosticPath?: string;
  /** Processes that outlived SIGKILL, or undefined when `ps` failed. */
  readonly survivors: number | undefined;
};

const ProcessRow = Schema.Struct({
  pid: Schema.Int,
  ppid: Schema.Int,
  pgid: Schema.Int,
  uid: Schema.Int,
  started: Schema.String.check(
    Schema.isPattern(/^[A-Za-z]{3} [A-Za-z]{3} \d{1,2} \d{2}:\d{2}:\d{2} \d{4}$/),
  ),
  state: Schema.String,
  cpu: Schema.String,
});

type ProcessRow = typeof ProcessRow.Type;

function parseProcesses(output: string): Array<ProcessRow> {
  return output
    .trim()
    .split("\n")
    .map((line) => {
      const [pid, ppid, pgid, uid, day, month, date, time, year, state, cpu] = line
        .trim()
        .split(/\s+/);

      return Schema.decodeSync(ProcessRow)({
        pid: Number(pid),
        ppid: Number(ppid),
        pgid: Number(pgid),
        uid: Number(uid),
        started: [day, month, date, time, year].join(" "),
        state,
        cpu,
      });
    });
}

const identity = ({ pid, started }: ProcessRow) => `${pid} ${started}`;

function family(rows: ReadonlyArray<ProcessRow>, root: number, known: Set<string>) {
  const members = new Set(
    rows.flatMap((row) => (row.pgid === root || known.has(identity(row)) ? [row.pid] : [])),
  );

  for (let size = -1; size !== members.size;) {
    size = members.size;

    for (const row of rows) {
      if (members.has(row.ppid)) {
        members.add(row.pid);
      }
    }
  }

  return rows.filter(
    (row) => members.has(row.pid) && row.uid === process.getuid?.() && !row.state.startsWith("Z"),
  );
}

export class BoundedCommand extends Context.Service<
  BoundedCommand,
  {
    readonly run: (
      command: string,
      args: ReadonlyArray<string>,
      options: BoundedCommandOptions,
    ) => Effect.Effect<BoundedCommandResult, BoundedCommandError>;
  }
>()("dotfiles/maintenance/BoundedCommand") {
  static readonly layer = Layer.effect(
    BoundedCommand,
    Effect.gen(function* () {
      const spawner = yield* ChildProcessSpawner.ChildProcessSpawner;
      const runner = yield* CommandRunner;

      const snapshot = runner
        .run("/bin/ps", ["-axo", "pid=,ppid=,pgid=,uid=,lstart=,stat=,pcpu="], {
          timeoutMs: 2000,
          env: { LC_ALL: "C" },
        })
        .pipe(
          Effect.flatMap(({ status, stdout }) =>
            Effect.try(() => {
              if (status !== 0) {
                throw new Error(`ps exited ${status}`);
              }

              return parseProcesses(stdout);
            }),
          ),
          Effect.retry({ times: 2, schedule: Schedule.spaced("50 millis") }),
        );

      const stop = Effect.fn("BoundedCommand.stop")(
        function* (root: number, graceMs: number) {
          const known = new Set<string>();

          const remaining = Effect.gen(function* () {
            const rows = family(yield* snapshot, root, known);

            for (const row of rows) {
              known.add(identity(row));
            }

            return rows;
          });

          let rows = yield* remaining;

          const signal = (kind: NodeJS.Signals) =>
            Effect.forEach(
              rows,
              ({ pid }) => Effect.try(() => process.kill(pid, kind)).pipe(Effect.ignore),
              { discard: true },
            );

          const waitFor = Effect.fn("BoundedCommand.waitFor")(function* (
            durationMs: number,
            repeat: Effect.Effect<void>,
          ) {
            const deadline = (yield* Clock.currentTimeMillis) + durationMs;

            while (rows.length > 0 && (yield* Clock.currentTimeMillis) < deadline) {
              yield* Effect.sleep(Math.min(100, durationMs));
              rows = yield* remaining;
              yield* repeat;
            }
          });

          yield* signal("SIGTERM");
          yield* waitFor(graceMs, Effect.void);
          const kill = Effect.suspend(() => signal("SIGKILL"));
          yield* kill;
          yield* waitFor(1000, kill);

          return rows.length;
        },
        (effect, root) =>
          effect.pipe(
            Effect.tapError(() =>
              Effect.try(() => process.kill(-root, "SIGKILL")).pipe(Effect.ignore),
            ),
            Effect.orElseSucceed(() => undefined),
          ),
      );

      const diagnose = Effect.fn("BoundedCommand.diagnose")(
        function* (root: number, directory: string, timeoutMs: number) {
          const rows = family(yield* snapshot, root, new Set());
          const stacks: Array<{ pid: number; callGraph: string }> = [];

          if (process.platform === "darwin") {
            for (const { pid } of rows.toReversed().slice(0, 3)) {
              const sample = yield* runner
                .run("/usr/bin/sample", [String(pid), "1", "1", "-file", "/dev/stdout"], {
                  timeoutMs: 2000,
                })
                .pipe(Effect.option);

              const callGraph = Option.match(sample, {
                onNone: () => undefined,
                onSome: ({ stdout }) => /Call graph:[^]*?(?=Binary Images:|$)/.exec(stdout)?.[0],
              });

              if (callGraph) {
                stacks.push({ pid, callGraph: callGraph.slice(0, 64 * 1024) });
              }
            }
          }

          return yield* Effect.try(() => {
            mkdirSync(directory, { recursive: true, mode: 0o700 });
            const info = lstatSync(directory);

            if (!info.isDirectory() || info.uid !== process.getuid?.() || info.mode & 0o077) {
              throw new Error("Unsafe diagnostic directory");
            }

            const path = join(directory, "software-update-timeout.json");
            writeFileAtomic(
              path,
              `${JSON.stringify({
                version: 1,
                capturedAt: new Date().toISOString(),
                timeoutMs,
                processes: rows.slice(0, 256),
                stacks,
              })}\n`,
            );

            return path;
          });
        },
        Effect.timeout(10_000),
        Effect.orElseSucceed(() => undefined),
      );

      const run = Effect.fn("BoundedCommand.run")(
        function* (command: string, args: ReadonlyArray<string>, options: BoundedCommandOptions) {
          const timeoutMs = options.timeoutMs ?? 60 * 60_000;
          const graceMs = options.termGraceMs ?? 10_000;
          let stopped = false;

          const handle = yield* spawner.spawn(
            ChildProcess.make(command, args, {
              stdin: "ignore",
              stdout: "inherit",
              stderr: "inherit",
              detached: true,
              killSignal: "SIGKILL",
            }),
          );

          const root = Number(handle.pid);

          yield* Effect.addFinalizer(() =>
            stopped ? Effect.void : Effect.asVoid(stop(root, graceMs)),
          );

          const outcome = yield* handle.exitCode.pipe(
            Effect.map((status) => ({ status: Number(status), timedOut: false })),
            Effect.timeoutOrElse({
              duration: timeoutMs,
              orElse: () => Effect.succeed({ status: 124, timedOut: true }),
            }),
          );

          const diagnosticPath = outcome.timedOut
            ? yield* diagnose(root, options.diagnosticDirectory, timeoutMs)
            : undefined;

          const survivors = yield* stop(root, graceMs);
          stopped = true;

          return { ...outcome, diagnosticPath, survivors };
        },
        Effect.scoped,
        Effect.mapError((cause) => new BoundedCommandError({ cause })),
      );

      return BoundedCommand.of({ run });
    }),
  );
}
