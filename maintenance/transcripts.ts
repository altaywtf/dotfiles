#!/usr/bin/env node

import { NodeServices } from "@effect/platform-node";
import { Console, Effect, Layer, Schema } from "effect";
import { existsSync, mkdirSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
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

  const scheduled = process.argv.includes("--scheduled");

  if (scheduled && !existsSync(join(directory, "enabled"))) {
    return;
  }

  process.umask(0o077);
  mkdirSync(directory, { recursive: true, mode: 0o700 });
  yield* Effect.acquireRelease(
    Effect.sync(() => acquireDirectoryLock(join(directory, "lock"))),
    (release) => Effect.sync(release),
  );
  const pending = join(directory, "pending.jsonl");

  const runner = yield* CommandRunner;

  const upload = Effect.gen(function* () {
    const config = join(homedir(), ".config/fnox/transcripts.toml");

    if (!existsSync(config)) {
      return;
    }

    const receipt = join(directory, "uploaded");
    const lastUpload = statSync(receipt, { throwIfNoEntry: false });

    if (
      lastUpload &&
      lastUpload.mtimeMs >= statSync(latest).mtimeMs &&
      lastUpload.mtimeMs >= statSync(config).mtimeMs
    ) {
      return;
    }

    const result = yield* runner.run("fnox", [
      "-c",
      config,
      "exec",
      "--",
      "restic",
      "backup",
      "--tag",
      "transcripts",
      latest,
    ]);

    if (result.status !== 0) {
      return yield* fail(
        `Transcript backup exited ${result.status}; check the restic repository and retry.`,
      );
    }

    writeFileSync(receipt, "", { mode: 0o600 });
    yield* Console.log("Uploaded the verified transcript archive.");
  });

  if (
    scheduled &&
    statSync(latest, { throwIfNoEntry: false })?.mtime.toDateString() === new Date().toDateString()
  ) {
    return yield* upload;
  }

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
  yield* upload;
});

runMain(
  archive.pipe(
    Effect.scoped,
    Effect.provide(Layer.provideMerge(CommandRunner.layer, NodeServices.layer)),
  ),
);
