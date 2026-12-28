#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Console, Effect, Layer, Schema } from "effect";
import { existsSync, mkdirSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { homedir, hostname } from "node:os";
import { join } from "node:path";
import { snapshotHistory, snapshotProjects } from "./transcript-history.ts";
import { CommandRunner, runChecked } from "../lib/command.ts";
import { acquireDirectoryLock } from "../lib/lock.ts";
import { fail, runMain, toCliFailure } from "../lib/program.ts";

const Receipt = Schema.fromJsonString(
  Schema.Struct({ counts: Schema.Struct({ session: Schema.Int, message: Schema.Int }) }),
);

const directory = join(homedir(), ".local/state/dotfiles/transcripts");
const config = join(homedir(), ".config/fnox/transcripts.toml");
const archives = join(directory, "recall");
const enabled = join(directory, "enabled");
const historyEnabled = join(directory, "codex-history");
const scheduled = process.argv.includes("--scheduled");

const exported = () =>
  existsSync(archives)
    ? readdirSync(archives)
        .filter((name) => /^recall-\d+\.jsonl$/.test(name))
        .sort()
        .map((name) => join(archives, name))
    : [];

const verify = Effect.fn("verify")(function* (file: string) {
  const { stdout } = yield* runChecked("recall", ["verify", file]);
  const { counts } = yield* Schema.decodeEffect(Receipt)(stdout);

  if (!counts.session || !counts.message) {
    return yield* fail("The transcript archive is empty.");
  }

  return counts;
});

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
  const files = exported();
  const latest = files.at(-1);
  const local = latest ? statSync(latest) : undefined;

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
        (!last.paths.includes(archives) || (local && last.time.getTime() < local.mtimeMs))
      ) {
        problems.push("latest archive not backed up");
      }
    }
  }

  if (!local || stale(local.mtimeMs)) {
    problems.push("local archive missing or stale");
  }

  if (latest && local) {
    const counts = yield* verify(latest);
    yield* Console.log(
      `Local ${local.mtime.toISOString()}: ${counts.session} conversations, ${counts.message} messages.`,
    );

    if (files.length > 2) {
      problems.push("an older archive has more than the latest one");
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

  const upload = Effect.gen(function* () {
    const latest = exported().at(-1);

    if (!existsSync(config) || !latest) {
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

    yield* restic("backup", "--tag", "transcripts", archives);
    writeFileSync(receipt, "", { mode: 0o600 });
    yield* Console.log("Uploaded the verified transcript archive.");
  });

  const current = exported().at(-1);

  if (
    scheduled &&
    current &&
    statSync(current).mtime.toDateString() === new Date().toDateString()
  ) {
    return yield* upload;
  }

  yield* runChecked("recall", ["index"]);
  yield* runChecked("recall", ["export", archives]);
  const created = exported().at(-1);

  if (!created) {
    return yield* fail("recall export wrote no archive.");
  }

  const counts = yield* verify(created);
  yield* Console.log(`Verified ${counts.session} conversations and ${counts.message} messages.`);
  yield* upload;
});

const action = process.argv.includes("--health")
  ? health
  : process.argv.includes("--history")
    ? history
    : archive;

runMain(
  action.pipe(Effect.scoped, Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices))),
);
