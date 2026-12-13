import { Predicate } from "effect";
import type { Schema } from "effect";
import { errorMessage, sanitizeDiagnostic } from "../lib/diagnostics.ts";
import { spawn } from "node:child_process";
import type { CommandRunner, RawCommandResult } from "./command.ts";

type ProbeStatus = "ok" | "failed" | "timed_out" | "unavailable";

export type ProbeResult<Value = Schema.Json> = {
  status: ProbeStatus;
  required: boolean;
  duration_ms: number;
  value?: Value;
  error?: string;
};

export type Probe<Value extends Schema.Json = Schema.Json> = {
  id: string;
  command: string;
  args: ReadonlyArray<string>;
  required: boolean;
  timeoutMs?: number;
  env?: NodeJS.ProcessEnv;
  allowedStatuses?: ReadonlyArray<number>;
  parse: (result: RawCommandResult) => Value;
};

const defaultTimeoutMs = 15_000;

export function probe<Value extends Schema.Json>(
  id: string,
  command: string,
  args: ReadonlyArray<string>,
  parse: Probe<Value>["parse"],
  options: Partial<Pick<Probe, "required" | "timeoutMs" | "env" | "allowedStatuses">> = {},
): Probe<Value> {
  return { id, command, args, parse, required: options.required ?? true, ...options };
}

export async function runProbe<Value extends Schema.Json>(
  spec: Probe<Value>,
  context: { cwd: string; env: NodeJS.ProcessEnv },
  runner: CommandRunner,
): Promise<ProbeResult<Value>> {
  const started = performance.now();
  const cwd = spec.env?.DOTFILES_CHECKOUT || context.cwd;
  const env = { ...context.env, ...spec.env };
  delete env.DOTFILES_CHECKOUT;

  const result = await runner(spec.command, spec.args, {
    cwd,
    env,
    timeoutMs: spec.timeoutMs ?? defaultTimeoutMs,
  });

  const duration_ms = Math.round(performance.now() - started);

  if (result.timedOut) {
    return {
      status: "timed_out",
      required: spec.required,
      duration_ms,
      error: `timed out after ${spec.timeoutMs ?? defaultTimeoutMs}ms`,
    };
  }

  if (Predicate.hasProperty(result.error, "code") && result.error.code === "ENOENT") {
    return {
      status: "unavailable",
      required: spec.required,
      duration_ms,
      error: `${spec.command} is unavailable`,
    };
  }

  const allowed = spec.allowedStatuses ?? [0];

  if (result.error || !allowed.includes(result.status)) {
    const diagnostic = sanitizeDiagnostic(result.stderr || result.error?.message || result.stdout);

    return {
      status: "failed",
      required: spec.required,
      duration_ms,
      error: diagnostic || `exit ${result.status}`,
    };
  }

  try {
    return { status: "ok", required: spec.required, duration_ms, value: spec.parse(result) };
  } catch (error) {
    return {
      status: "failed",
      required: spec.required,
      duration_ms,
      error: errorMessage(error),
    };
  }
}

export function runProcess(
  command: string,
  args: ReadonlyArray<string>,
  options: { cwd: string; env: NodeJS.ProcessEnv; timeoutMs: number | null; signal?: AbortSignal },
): Promise<RawCommandResult> {
  return new Promise((finish) => {
    if (options.signal?.aborted) {
      finish({ status: 1, stdout: "", stderr: "", error: new Error("maintenance probe canceled") });

      return;
    }

    const child = spawn(command, [...args], {
      cwd: options.cwd,
      env: options.env,
      stdio: ["ignore", "pipe", "pipe"],
    });

    const stdout: Array<Buffer> = [];
    const stderr: Array<Buffer> = [];
    let phase: "running" | "terminating" | "draining" | "finished" = "running";
    let timedOut = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let exitStatus: number | null | undefined;

    const complete = (status: number | null, error?: Error) => {
      if (phase === "finished") {
        return;
      }

      phase = "finished";
      clearTimeout(timer);
      options.signal?.removeEventListener("abort", cancel);
      child.stdout.destroy();
      child.stderr.destroy();

      if (timedOut) {
        child.unref();
      }

      const failure = options.signal?.aborted ? new Error("maintenance probe canceled") : error;
      finish({
        status: status ?? 1,
        stdout: Buffer.concat(stdout).toString(),
        stderr: Buffer.concat(stderr).toString(),
        timedOut,
        ...(failure && { error: failure }),
      });
    };

    const drain = () => {
      clearTimeout(timer);
      phase = "draining";
      timer = setTimeout(() => {
        if (exitStatus !== undefined || !options.signal?.aborted) {
          complete(exitStatus ?? 1);
        }
      }, 200);
    };

    const terminate = () => {
      clearTimeout(timer);
      phase = "terminating";
      timer = setTimeout(() => {
        if (!options.signal?.aborted) {
          drain();
        }

        if (exitStatus === undefined) {
          child.kill("SIGKILL");
        }
      }, 200);

      if (exitStatus === undefined) {
        child.kill("SIGTERM");
      }
    };

    const cancel = () => {
      if (exitStatus !== undefined) {
        drain();
      } else if (phase === "running") {
        terminate();
      }
    };

    options.signal?.addEventListener("abort", cancel, { once: true });

    if (options.timeoutMs !== null) {
      timer = setTimeout(() => {
        timedOut = true;
        terminate();
      }, options.timeoutMs);
    }

    child.stdout.on("data", (chunk: Buffer) => stdout.push(chunk));
    child.stderr.on("data", (chunk: Buffer) => stderr.push(chunk));
    child.on("error", (error) => complete(127, error));
    child.on("exit", (status) => {
      exitStatus = status;

      if (options.signal?.aborted && phase !== "finished") {
        drain();
      }
    });
    child.on("close", (status) => complete(status));
  });
}
