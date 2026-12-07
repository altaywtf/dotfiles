import { NodeRuntime } from "@effect/platform-node";
import { Cause, Effect, Schema } from "effect";
import { errorMessage } from "./diagnostics.ts";

export class CliFailure extends Schema.TaggedError<CliFailure, { readonly brand: unique symbol }>()(
  "CliFailure",
  {
    exitCode: Schema.Int,
    message: Schema.String,
    cause: Schema.optionalKey(Schema.Defect()),
  },
) {}

export const isCliFailure = Schema.is(CliFailure);

export const fail = (message: string, exitCode = 1): Effect.Effect<never, CliFailure> =>
  Effect.fail(new CliFailure({ exitCode, message }));

export const toCliFailure = (error: unknown): CliFailure =>
  isCliFailure(error)
    ? error
    : new CliFailure({
        exitCode: 1,
        message: errorMessage(error),
        cause: error,
      });

export function runMain<E>(program: Effect.Effect<void, E>): void {
  program.pipe(
    Effect.catchCauseIf(
      (cause) => !Cause.hasInterruptsOnly(cause),
      (cause) =>
        Effect.sync(() => {
          const error = cause.reasons.find(Cause.isFailReason)?.error;

          const failure =
            !Cause.hasDies(cause) && isCliFailure(error)
              ? error
              : new CliFailure({
                  exitCode: 1,
                  message: Cause.hasDies(cause)
                    ? Cause.pretty(cause)
                    : error instanceof Error
                      ? error.message
                      : String(error),
                });

          process.stderr.write(`FAILED: ${failure.message}\n`);
          process.exitCode = failure.exitCode;
        }),
    ),
    NodeRuntime.runMain({ disableErrorReporting: true }),
  );
}
