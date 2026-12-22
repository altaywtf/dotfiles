import { spawnSync } from "node:child_process";
import { accessSync, constants } from "node:fs";
import { delimiter, join } from "node:path";
import { Predicate } from "effect";
import { CliFailure } from "../lib/program.ts";

type CommandResult = {
  status: number;
  stdout: string;
  stderr: string;
};

type StreamMode = "capture" | "ignore" | "inherit";

type RunOptions = {
  timeout?: number;
  input?: string;
  cwd?: string;
  env?: NodeJS.ProcessEnv;
  stdout?: StreamMode;
  stderr?: StreamMode;
};

export type Writer = {
  write(message: string): void;
};

export type Runtime = {
  env: NodeJS.ProcessEnv;
  repoDir?: string;
  stdout: Writer;
  stderr: Writer;
  commandExists(command: string): boolean;
  run(command: string, args: ReadonlyArray<string>, options?: RunOptions): CommandResult;
};

function stream(mode: StreamMode | undefined): "ignore" | "inherit" | "pipe" {
  return mode === "capture" ? "pipe" : (mode ?? "inherit");
}

function isExecutable(path: string): boolean {
  try {
    accessSync(path, constants.X_OK);

    return true;
  } catch {
    return false;
  }
}

export function createRuntime(env: NodeJS.ProcessEnv = process.env): Runtime {
  return {
    env,
    stdout: process.stdout,
    stderr: process.stderr,
    commandExists(command) {
      return (env.PATH ?? "")
        .split(delimiter)
        .filter((directory) => directory.length > 0)
        .some((directory) => isExecutable(join(directory, command)));
    },
    run(command, args, options = {}) {
      const timeout = options.timeout ?? 120_000;

      const result = spawnSync(command, args, {
        encoding: "utf8",
        timeout,
        killSignal: "SIGKILL",
        cwd: options.cwd,
        env: options.env ?? env,
        input: options.input,
        stdio: [
          options.input === undefined ? "ignore" : "pipe",
          stream(options.stdout),
          stream(options.stderr),
        ],
      });

      if (result.error && "code" in result.error && result.error.code === "ETIMEDOUT") {
        return {
          status: 124,
          stdout: "",
          stderr: `command timed out after ${timeout}ms`,
        };
      }

      return {
        status: result.status ?? 127,
        stdout: Predicate.isString(result.stdout) ? result.stdout : "",
        stderr: result.error?.message ?? (Predicate.isString(result.stderr) ? result.stderr : ""),
      };
    },
  };
}

export function writeLine(writer: Writer, message: string): void {
  writer.write(`${message}\n`);
}

export function resolveProfileName(
  runtime: Runtime,
  scriptDir: string,
  expectedProfile: string | undefined,
): string {
  const args = expectedProfile === undefined ? [] : ["--expected", expectedProfile];

  const result = runtime.run(join(scriptDir, "resolve-profile.ts"), args, {
    stdout: "capture",
    stderr: "capture",
  });

  if (result.status !== 0) {
    const detail = result.stderr.trim();
    throw new CliFailure({
      exitCode: result.status === 2 || result.status === 3 ? result.status : 1,
      message: `Profile resolution failed${detail ? `: ${detail}` : ""}`,
    });
  }

  return result.stdout.trim();
}
