#!/usr/bin/env node

import { NodeServices } from "@effect/platform-node";
import { Console, Effect, Layer, Schema } from "effect";
import {
  existsSync,
  mkdirSync,
  readdirSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { homedir, hostname } from "node:os";
import { join } from "node:path";
import { snapshotHistory, snapshotProjects } from "./transcript-history.ts";
import { CommandRunner, runChecked } from "../lib/command.ts";
import { acquireDirectoryLock } from "../lib/lock.ts";
import { fail, runMain, toCliFailure } from "../lib/program.ts";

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

const directory = join(homedir(), ".local/state/dotfiles/transcripts");
const config = join(homedir(), ".config/fnox/transcripts.toml");
const latest = join(directory, "latest.jsonl");
const enabled = join(directory, "enabled");
const historyEnabled = join(directory, "codex-history");
const scheduled = process.argv.includes("--scheduled");

const restic = Effect.fn("restic")(function* (...args: Array<string>) {
  const { stdout } = yield* runChecked("fnox", ["-c", config, "exec", "--", "restic", ...args]);

  return stdout;
});

const history = Effect.gen(function* () {
  if (scheduled && (!existsSync(enabled) || !existsSync(historyEnabled))) {
    return;
  }

  if (!existsSync(config) || !existsSync(historyEnabled)) {
    return yield* fail("Configure transcript backups and enable Codex history first.");
  }

  const receipt = join(directory, "history-uploaded");

  if (
    scheduled &&
    statSync(receipt, { throwIfNoEntry: false })?.mtime.toDateString() === new Date().toDateString()
  ) {
    return;
  }

  process.umask(0o077);
  yield* Effect.acquireRelease(
    Effect.sync(() => acquireDirectoryLock(join(directory, "history.lock"))),
    (release) => Effect.sync(release),
  );

  const root = process.env.CODEX_HOME || join(homedir(), ".codex");

  const entries = readdirSync(root, { withFileTypes: true });

  const sources = entries.filter(
    (entry) => entry.isFile() && /^thread_history_\d+\.sqlite$/.test(entry.name),
  );

  if (!sources.length) {
    return yield* fail("Codex history database missing.");
  }

  const staging = join(directory, "history-staging");
  mkdirSync(staging, { recursive: true, mode: 0o700 });
  const files: Array<string> = [];

  for (const source of sources) {
    const target = join(staging, source.name);
    yield* Effect.tryPromise(() => snapshotHistory(join(root, source.name), target)).pipe(
      Effect.mapError(toCliFailure),
    );
    files.push(target);
  }

  const states = entries
    .filter((entry) => entry.isFile() && /^state_\d+\.sqlite$/.test(entry.name))
    .map((entry) => join(root, entry.name));

  const projects = join(staging, "thread_projects.sqlite");

  const { unmapped, unavailable } = yield* Effect.try(() =>
    snapshotProjects(files, states, projects),
  ).pipe(Effect.mapError(toCliFailure));

  files.push(projects);
  yield* restic("backup", "--tag", "codex-history", ...files);
  writeFileSync(receipt, "", { mode: 0o600 });

  for (const file of files) {
    rmSync(file);
  }

  yield* Console.log(
    `Uploaded verified Codex history: ${unmapped} unmapped threads, ${unavailable} unreadable state databases.`,
  );
});

const Snapshots = Schema.fromJsonString(
  Schema.Array(
    Schema.Struct({
      hostname: Schema.String,
      time: Schema.DateFromString,
      short_id: Schema.NonEmptyString,
      tags: Schema.Array(Schema.String),
      paths: Schema.Array(Schema.String),
      summary: Schema.optional(
        Schema.Struct({ data_added_packed: Schema.optional(Schema.Finite) }),
      ),
    }),
  ),
);

const health = Effect.gen(function* () {
  const problems: Array<string> = [];
  const now = Date.now();
  const stale = (time: number) => now - time > 48 * 60 * 60 * 1000;
  const local = statSync(latest, { throwIfNoEntry: false });

  if (!existsSync(enabled)) {
    problems.push("schedule disabled");
  }

  if (!existsSync(config)) {
    problems.push("remote not configured");
  }

  if (existsSync(config)) {
    const all = yield* Schema.decodeEffect(Snapshots)(
      yield* restic("snapshots", "--no-lock", "--no-cache", "--json", "--host", hostname()),
    );

    const snapshots = all
      .filter((s) => s.hostname === hostname())
      .sort((a, b) => b.time.getTime() - a.time.getTime());

    for (const tag of ["transcripts", "codex-history", "transcript-recovery"]) {
      const matches = snapshots.filter((s) => s.tags.includes(tag));
      const last = matches[0];

      if (last) {
        yield* Console.log(
          `${tag}: ${matches.length} snapshots; latest ${last.short_id} ${last.time.toISOString()}; added ${last.summary?.data_added_packed ?? "unknown"} bytes`,
        );
      }

      if (tag === "transcript-recovery") {
        continue;
      }

      if (tag === "codex-history" && !existsSync(historyEnabled)) {
        if (last) {
          problems.push("Codex history disabled");
        }

        continue;
      }

      if (!last || stale(last.time.getTime())) {
        problems.push(`${tag} missing or stale`);
      } else if (
        tag === "transcripts" &&
        (!last.paths.includes(latest) || (local && last.time.getTime() < local.mtimeMs))
      ) {
        problems.push("latest archive not backed up");
      }
    }
  }

  if (!local || stale(local.mtimeMs)) {
    problems.push("local archive missing or stale");
  }

  if (local) {
    const verify = Effect.fn("verify")(function* (file: string) {
      const result = yield* runChecked("cass", ["archive", "verify", file]);

      return (yield* Schema.decodeEffect(Receipt)(result.stdout)).tables;
    });

    const tables = yield* verify(latest);
    yield* Console.log(
      `Local ${local.mtime.toISOString()}: ${tables.conversations} conversations, ${tables.messages} messages.`,
    );
    const previous = join(directory, "previous.jsonl");

    if (!tables.messages || !tables.conversations) {
      problems.push("empty archive");
    }

    if (existsSync(previous)) {
      const before = yield* verify(previous);

      if (tables.conversations < before.conversations || tables.messages < before.messages) {
        problems.push("archive counts dropped");
      }
    }
  }

  if (problems.length) {
    return yield* fail(problems.join("; "));
  }
});

const archive = Effect.gen(function* () {
  if (scheduled && !existsSync(enabled)) {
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

    yield* restic("backup", "--tag", "transcripts", latest);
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
    const result = yield* runner.run("cass", args, {
      env:
        scheduled && args[0] === "index"
          ? { CASS_INCREMENTAL_AUTHORITATIVE_LEXICAL_REPAIR: "1" }
          : undefined,
    });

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

const action = process.argv.includes("--health")
  ? health
  : process.argv.includes("--history")
    ? history
    : archive;

runMain(
  action.pipe(
    Effect.scoped,
    Effect.provide(Layer.provideMerge(CommandRunner.layer, NodeServices.layer)),
  ),
);
