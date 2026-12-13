#!/usr/bin/env node

import { NodeServices } from "@effect/platform-node";
import { Console, Effect, Layer, Schema } from "effect";
import { existsSync, mkdirSync, renameSync, rmSync, statSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { CommandRunner } from "../lib/command.ts";
import { acquireDirectoryLock } from "../lib/lock.ts";
import { fail, runMain } from "../lib/program.ts";

const Scan = Schema.fromJsonString(
  Schema.Struct({
    success: Schema.Literal(true),
    data_dir: Schema.NonEmptyString,
    quarantined_conversations: Schema.Literal(0),
    indexing_stats: Schema.Struct({
      scan_had_errors: Schema.Literal(false),
      incomplete_remote_sources: Schema.Literal(false),
    }),
  }),
);

const Receipt = Schema.fromJsonString(
  Schema.Struct({
    integrity_verified: Schema.Literal(true),
    tables: Schema.Struct({ conversations: Schema.Int, messages: Schema.Int }),
  }),
);

const archive = Effect.gen(function* () {
  const directory = join(homedir(), ".local/state/dotfiles/transcripts");
  const latest = join(directory, "latest.jsonl");

  if (process.argv.includes("--scheduled")) {
    if (
      !existsSync(join(directory, "enabled")) ||
      statSync(latest, { throwIfNoEntry: false })?.mtime.toDateString() ===
        new Date().toDateString()
    ) {
      return;
    }
  }

  process.umask(0o077);
  mkdirSync(directory, { recursive: true, mode: 0o700 });
  yield* Effect.acquireRelease(
    Effect.sync(() => acquireDirectoryLock(join(directory, "lock"))),
    (release) => Effect.sync(release),
  );
  const pending = join(directory, "pending.jsonl");

  const runner = yield* CommandRunner;

  const cass = Effect.fn("cass")(function* (...args: Array<string>) {
    const result = yield* runner.run("cass", args);

    if (result.status !== 0) {
      return yield* fail(
        `cass ${args.slice(0, 2).join(" ")} exited ${result.status}; run manually to inspect.`,
      );
    }

    return result.stdout;
  });

  rmSync(pending, { force: true });

  const scan = yield* Schema.decodeEffect(Scan)(yield* cass("index", "--json")).pipe(
    Effect.catch(() => fail("Incomplete cass scan; inspect cass index --json locally.")),
  );

  yield* cass(
    "archive",
    "export",
    "--data-dir",
    scan.data_dir,
    "--archive-id",
    "local",
    "--include-private",
    "--output",
    pending,
  );

  const { tables } = yield* Schema.decodeEffect(Receipt)(yield* cass("archive", "verify", pending));

  if (tables.messages < 1) {
    return yield* fail("Refusing to publish an empty transcript archive.");
  }

  if (existsSync(latest)) {
    renameSync(latest, join(directory, "previous.jsonl"));
  }

  renameSync(pending, latest);
  yield* Console.log(
    `Verified ${tables.conversations} conversations and ${tables.messages} messages.`,
  );
});

runMain(
  archive.pipe(
    Effect.scoped,
    Effect.provide(Layer.provideMerge(CommandRunner.layer, NodeServices.layer)),
  ),
);
