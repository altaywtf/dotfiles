#!/usr/bin/env node

import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join, relative, resolve } from "node:path";
import { NodeServices } from "@effect/platform-node";
import { Effect, Predicate, Schema } from "effect";
import { CommandRunner } from "../lib/command.ts";
import { cacheCleanup } from "./cache-cleanup.ts";
import { acquireDirectoryLock } from "../lib/lock.ts";
import { capLogs, dailyLog, logDirectory } from "./logs.ts";
import { cleanRepository, discoverRepositories, openFiles } from "./repositories.ts";

type Entry = { target: string; result: string };

const interval = 3 * 86_400_000;

const State = Schema.Struct({
  lastRun: Schema.Number,
  lastCache: Schema.Number,
  candidates: Schema.Record(
    Schema.String,
    Schema.Struct({ head: Schema.String, since: Schema.Number }),
  ),
});

type State = typeof State.Type;

type LoadedState = { state: State; recovered: boolean };

export function readState(statePath: string): LoadedState {
  const empty: State = { lastRun: 0, lastCache: 0, candidates: {} };
  let text: string;

  try {
    text = readFileSync(statePath, "utf8");
  } catch (error) {
    if (Predicate.hasProperty(error, "code") && error.code === "ENOENT") {
      return { state: empty, recovered: false };
    }

    throw error;
  }

  try {
    return {
      state: Schema.decodeUnknownSync(Schema.fromJsonString(State))(text),
      recovered: false,
    };
  } catch {
    return { state: empty, recovered: true };
  }
}

export async function hygiene(
  home: string,
  apply: boolean,
  scheduled: boolean,
  now = Date.now(),
  signal?: AbortSignal,
): Promise<void> {
  signal?.throwIfAborted();
  const directory = join(home, ".local/state/dotfiles");
  const statePath = join(directory, "hygiene.json");
  const { state, recovered } = readState(statePath);

  if (recovered) {
    process.stderr.write(
      `Hygiene state was undecodable and is treated as empty; grace periods restart: ${statePath}\n`,
    );
  }

  if (scheduled && now >= state.lastRun && now - state.lastRun < interval) {
    process.stdout.write("Host hygiene: next run is not due.\n");

    return;
  }

  mkdirSync(directory, { recursive: true, mode: 0o700 });
  let release: () => void;

  try {
    release = acquireDirectoryLock(join(directory, "hygiene.lock"));
  } catch (error) {
    throw new Error("hygiene lock exists; check for an active or interrupted cleanup", {
      cause: error,
    });
  }

  try {
    const roots = [".codex/worktrees", ".claude/worktrees", "projects"].map((path) =>
      join(home, path),
    );

    const next: Record<string, { head: string; since: number }> = {};
    const reports: Record<string, Array<Entry>> = {};
    const failures: Array<string> = [];
    const activity = () => openFiles(home);

    for (const repo of discoverRepositories(join(home, "projects"))) {
      try {
        const result = cleanRepository(repo, roots, state.candidates, now, apply, activity);
        reports[repo] = result.entries;
        Object.assign(next, result.candidates);
      } catch (error) {
        const message = error instanceof Error ? error.message : "inspection failed";
        failures.push(`inspect ${relative(home, repo)}: ${message}`);
        reports[repo] = [{ target: repo, result: message }];
      }
    }

    const cacheDue = !scheduled || now - state.lastCache >= interval;

    const cache = cacheDue
      ? await Effect.runPromise(
          cacheCleanup(home, apply).pipe(
            Effect.provide(CommandRunner.layer),
            Effect.provide(NodeServices.layer),
          ),
          { signal },
        )
      : { status: 0, stdout: "Cache cleanup is not due.", failures: [] };

    process.stdout.write(`${cache.stdout}\n`);
    failures.push(...cache.failures.map((failure) => `cache cleanup: ${failure}`));
    const logs = apply ? capLogs(logDirectory(home)) : [];
    failures.push(
      ...logs
        .filter((entry) => entry.result.startsWith("log cap failed"))
        .map((entry) => `${entry.result}: ${entry.target}`),
    );

    const report = JSON.stringify(
      {
        startedAt: new Date(now).toISOString(),
        finishedAt: new Date().toISOString(),
        apply,
        repositories: reports,
        cacheExitCode: cache.status,
        logs,
      },
      null,
      2,
    );

    process.stdout.write(`${report}\n`);

    if (apply) {
      writeFileSync(dailyLog(home, "hygiene", now), `${cache.stdout}\n${report}\n`, {
        flag: "a",
        mode: 0o600,
      });
      const temporary = `${statePath}.${process.pid}.tmp`;
      writeFileSync(
        temporary,
        JSON.stringify({
          lastRun: failures.length > 0 ? 0 : now,
          lastCache: cacheDue && cache.status === 0 ? now : state.lastCache,
          candidates: next,
        }),
        { mode: 0o600 },
      );
      renameSync(temporary, statePath);
    }

    for (const failure of failures) {
      process.stdout.write(`hygiene warning: failed: ${failure}\n`);
    }

    if (failures.length > 0) {
      throw new Error(
        `${failures.length} hygiene ${failures.length === 1 ? "check" : "checks"} failed: ${failures.join("; ")}`,
      );
    }
  } finally {
    release();
  }
}

if (process.argv[1] && import.meta.filename === resolve(process.argv[1])) {
  const controller = new AbortController();
  let interrupted: "SIGINT" | "SIGTERM" | undefined;

  const interrupt = (signal: "SIGINT" | "SIGTERM") => {
    interrupted ??= signal;
    controller.abort();
  };

  const onInterrupt = () => interrupt("SIGINT");
  const onTerminate = () => interrupt("SIGTERM");
  process.on("SIGINT", onInterrupt);
  process.on("SIGTERM", onTerminate);

  try {
    if (
      process.getuid?.() === 0 ||
      process.argv.slice(2).some((arg) => !["--apply", "--scheduled", "--dry-run"].includes(arg))
    ) {
      throw new Error("Usage (as the owning user): hygiene.ts [--apply] [--scheduled] [--dry-run]");
    }

    await hygiene(
      homedir(),
      process.argv.includes("--apply") && !process.argv.includes("--dry-run"),
      process.argv.includes("--scheduled") && !process.argv.includes("--dry-run"),
      Date.now(),
      controller.signal,
    );
  } catch (error) {
    if (!interrupted) {
      process.stderr.write(`${error instanceof Error ? error.message : "hygiene failed"}\n`);
      process.exitCode = 1;
    }
  } finally {
    process.off("SIGINT", onInterrupt);
    process.off("SIGTERM", onTerminate);

    if (interrupted) {
      process.kill(process.pid, interrupted);
    }
  }
}
