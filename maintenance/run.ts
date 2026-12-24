#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Console, Effect, FileSystem, Layer, Option, Schema } from "effect";
import { hostname, userInfo } from "node:os";
import { join, resolve } from "node:path";
import { CommandRunner } from "../lib/command.ts";
import { fail, runMain } from "../lib/program.ts";
import { BoundedCommand } from "./bounded-command.ts";
import { awaitFullWake } from "./darwin/wake.ts";
import { dailyLog, logDirectory, rotateUpdateLog, updateFailures } from "./logs.ts";
import { writeFileAtomicEffect } from "../lib/atomic-write.ts";

const Job = Schema.Literal("software-update");

type Job = typeof Job.Type;

const AlertConfig = Schema.Struct({
  botToken: Schema.String.check(Schema.isPattern(/^\d+:[\w-]+$/)),
  chatId: Schema.String.check(Schema.isPattern(/^-?\d+$/)),
});

const AlertState = Schema.Struct({ failing: Schema.Boolean });

const SendResult = Schema.Struct({ ok: Schema.Literal(true) });

class AlertDeliveryError extends Schema.TaggedError<
  AlertDeliveryError,
  { readonly brand: unique symbol }
>()("AlertDeliveryError", { message: Schema.String }) {}

function describe(cause: unknown): string {
  if (!(cause instanceof Error)) {
    return String(cause);
  }

  const nested = cause.cause instanceof Error ? describe(cause.cause) : "";
  const message = cause.message || (nested ? "" : cause.name);

  return [message, nested].filter(Boolean).join(": ");
}

type Alert = "not-configured" | "not-needed" | "sent" | "failed";

type ReceiptFields = {
  state: "running" | "finished";
  exitCode?: number;
  survivors?: number;
  timedOut?: boolean;
  finishedAt?: string;
  alert?: Alert;
};

export const runUpdate = Effect.fn("runMonitoredUpdate")(function* (
  job: Job,
  home: string,
  command: string,
  args: ReadonlyArray<string>,
  send: typeof fetch = fetch,
) {
  const fs = yield* FileSystem.FileSystem;
  const runner = yield* BoundedCommand;
  const startedAt = new Date().toISOString();
  const directory = join(home, ".local/state/dotfiles/updates");
  const path = join(directory, `${job}.json`);
  const configPath = join(home, ".config/dotfiles/update-alerts.json");
  const alertStatePath = join(directory, `${job}-alert.json`);
  let alert: Alert = "not-configured";
  yield* Effect.try(() => rotateUpdateLog(home, job)).pipe(
    Effect.catch((error) =>
      Console.error(`Could not rotate update logs (${describe(error)}); updates will continue.`),
    ),
  );

  const receipt = Effect.fn("writeUpdateReceipt")(
    function* (fields: ReceiptFields) {
      const record = `${JSON.stringify({ version: 1, job, startedAt, ...fields })}\n`;
      yield* Console.log(`Update receipt: ${record.trim()}`);
      yield* Effect.gen(function* () {
        const history = yield* Effect.try(() => dailyLog(home, `${job}-history`));
        yield* fs.writeFileString(history, record, { flag: "a", mode: 0o600 });
      }).pipe(
        Effect.catch((error) =>
          Console.error(`Could not append update history: ${describe(error)}`),
        ),
      );
      yield* fs.makeDirectory(directory, { recursive: true, mode: 0o700 });
      yield* writeFileAtomicEffect(path, record);
    },
    Effect.catch((error) =>
      Console.error(`Could not write update receipt ${path}: ${describe(error)}`),
    ),
  );

  const destination = yield* Effect.gen(function* () {
    if (!(yield* fs.exists(configPath))) {
      return undefined;
    }

    const link = yield* fs.readLink(configPath).pipe(Effect.option);
    const info = yield* fs.stat(configPath);

    if (
      Option.isSome(link) ||
      info.type !== "File" ||
      Option.getOrUndefined(info.uid) !== process.getuid?.() ||
      (info.mode & 0o077) !== 0
    ) {
      return yield* fail("alert config must be an owner-only regular file");
    }

    return yield* Schema.decodeEffect(Schema.fromJsonString(AlertConfig))(
      yield* fs.readFileString(configPath),
    ).pipe(
      Effect.catchTag("SchemaError", () =>
        fail("alert config must be JSON with a Telegram botToken and chatId"),
      ),
    );
  }).pipe(
    Effect.catch((error) =>
      Effect.gen(function* () {
        alert = "failed";
        yield* Console.error(
          `Invalid update alert configuration ${configPath} (${describe(error)}); updates will continue without alerts.`,
        );

        return undefined;
      }),
    ),
  );

  yield* receipt({ state: "running" });

  const execution = yield* runner
    .run(command, args, { diagnosticDirectory: join(directory, "diagnostics") })
    .pipe(
      Effect.catch((error) =>
        Console.error(`Update command ${command} failed to execute: ${describe(error)}`).pipe(
          Effect.as({ status: 127, timedOut: false, survivors: 0 }),
        ),
      ),
    );

  const { timedOut, survivors } = execution;
  const status = survivors ? execution.status || 1 : execution.status;

  if (timedOut) {
    yield* Console.error("Update exceeded its execution deadline; reporting failure.");
    yield* Console.error(
      "diagnosticPath" in execution && execution.diagnosticPath
        ? `Timeout diagnostics: ${execution.diagnosticPath}`
        : "Timeout diagnostics could not be saved.",
    );
  }

  if (survivors === undefined) {
    yield* Console.error("Could not list processes; the update may have left some running.");
  } else if (survivors > 0) {
    yield* Console.error(`${survivors} update processes could not be stopped.`);
  }

  if (destination) {
    const failing = status !== 0;

    const notified = yield* fs.readFileString(alertStatePath).pipe(
      Effect.flatMap(Schema.decodeUnknownEffect(Schema.fromJsonString(AlertState))),
      Effect.map((state) => state.failing),
      Effect.orElseSucceed(() => false),
    );

    if (failing === notified) {
      alert = "not-needed";
    } else {
      const host = hostname();

      const log = failing
        ? yield* Effect.try(() => join(logDirectory(home), `${job}.log`)).pipe(
            Effect.flatMap((logPath) =>
              fs.readFileString(logPath).pipe(Effect.map((text) => ({ logPath, text }))),
            ),
            Effect.option,
          )
        : Option.none();

      const failures = updateFailures(
        Option.match(log, { onNone: () => "", onSome: ({ text }) => text.slice(-1_048_576) }),
      );

      const icon = failing ? "🔴" : "✅";
      const title = `${host}: ${job} ${failing ? "failed" : "recovered"}`;

      const details = failing
        ? [
            `user ${userInfo().username} · exit code ${status}${timedOut ? " · timed out" : ""}`,
            ...(failures.steps.length > 0 ? [`failed steps: ${failures.steps.join(", ")}`] : []),
            ...failures.checks.map((check) => `- ${check}`),
            ...(survivors ? [`processes still running: ${survivors}`] : []),
            ...("diagnosticPath" in execution && execution.diagnosticPath
              ? [`diagnostics: ${execution.diagnosticPath}`]
              : []),
          ]
        : [];

      const source = Option.isSome(log)
        ? [`log: ${log.value.logPath}`]
        : failing && process.platform === "linux"
          ? ["log: journalctl --user -u dotfiles-software-update"]
          : [];

      const text = [`${icon} ${title}`, ...source, ...details].join("\n").slice(0, 4000);

      alert = yield* Effect.tryPromise(async (signal) => {
        const response = await send(
          `https://api.telegram.org/bot${destination.botToken}/sendMessage`,
          {
            method: "POST",
            redirect: "error",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({
              chat_id: destination.chatId,
              text,
              entities: [{ type: "bold", offset: icon.length + 1, length: title.length }],
              disable_notification: !failing,
              link_preview_options: { is_disabled: true },
            }),
            signal: AbortSignal.any([signal, AbortSignal.timeout(10_000)]),
          },
        );

        const body = await response.text();

        if (!response.ok) {
          throw new Error(`alert rejected with HTTP ${response.status}`);
        }

        return body.slice(0, 65_536);
      }).pipe(
        Effect.flatMap((body) =>
          Schema.decodeEffect(Schema.fromJsonString(SendResult))(body).pipe(
            Effect.mapError(
              () =>
                new AlertDeliveryError({
                  message: "alert service returned an unexpected response",
                }),
            ),
          ),
        ),
        Effect.andThen(
          fs.writeFileString(alertStatePath, `${JSON.stringify({ failing })}\n`, { mode: 0o600 }),
        ),
        Effect.as("sent" as const),
        Effect.catch((error) =>
          Console.error(
            `Update alert delivery failed (${describe(error)}); the update will not be repeated.`,
          ).pipe(Effect.as("failed" as const)),
        ),
      );
    }
  }

  yield* receipt({
    state: "finished",
    finishedAt: new Date().toISOString(),
    exitCode: status,
    alert,
    timedOut: timedOut || undefined,
    survivors: survivors || undefined,
  });

  return status;
});

if (process.argv[1] && import.meta.filename === resolve(process.argv[1])) {
  const program = Effect.gen(function* () {
    const [job, separator, command, ...args] = process.argv.slice(2);

    if (!Schema.is(Job)(job) || separator !== "--" || !command || !process.env.HOME) {
      return yield* fail("Usage: run.ts <software-update> -- COMMAND [ARGS...]", 2);
    }

    if (process.platform === "darwin" && !(yield* awaitFullWake())) {
      return;
    }

    process.exitCode = yield* runUpdate(job, process.env.HOME, command, args);
  }).pipe(
    Effect.provide(
      BoundedCommand.layer.pipe(
        Layer.provideMerge(CommandRunner.layer),
        Layer.provideMerge(nodeServices),
      ),
    ),
  );

  runMain(program);
}
