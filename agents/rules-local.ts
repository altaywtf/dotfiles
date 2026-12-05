import { Console, Effect, FileSystem, Option } from "effect";
import { dirname, join } from "node:path";
import { CliFailure, fail } from "../lib/program.ts";
import { stripFrontmatter } from "./rules.ts";

export const validateLocalAgentRules = Effect.fn("validateLocalAgentRules")(function* (
  configDir: string,
  dryRun = false,
) {
  const fs = yield* FileSystem.FileSystem;

  for (const path of [
    join(configDir, "agents.start.md"),
    join(configDir, "claude-automode.json"),
    join(configDir, "claude-settings.json"),
    join(configDir, "codex.json"),
    join(configDir, "codex.rules"),
  ]) {
    const link = yield* fs.readLink(path).pipe(Effect.option);
    const exists = yield* fs.exists(path);

    if (Option.isSome(link) && !exists) {
      return yield* fail(`local agent rules link is broken: ${path}`);
    }

    if (!exists) {
      continue;
    }

    const info = yield* fs
      .stat(path)
      .pipe(
        Effect.mapError(
          () =>
            new CliFailure({ exitCode: 1, message: `cannot inspect local agent rules: ${path}` }),
        ),
      );

    if (info.type !== "File") {
      return yield* fail(`local agent rules must resolve to a regular file: ${path}`);
    }

    if (Option.getOrUndefined(info.uid) !== process.getuid?.()) {
      return yield* fail(`local agent rules must be owned by the current user: ${path}`);
    }

    if ((info.mode & 0o022) !== 0) {
      return yield* fail(`local agent rules must not grant group or other write access: ${path}`);
    }

    if ((info.mode & 0o077) !== 0) {
      if (dryRun) {
        yield* Console.warn(`would restrict local agent rules to owner-only access: ${path}`);
        continue;
      }

      yield* fs.chmod(path, info.mode & 0o700).pipe(
        Effect.mapError(
          () =>
            new CliFailure({
              exitCode: 1,
              message: `cannot restrict local agent rules: ${path}`,
            }),
        ),
      );
      yield* Console.warn(`restricted local agent rules to owner-only access: ${path}`);
    }
  }
});

export const renderAgentStart = Effect.fn("renderAgentStart")(function* (
  configDir: string,
  outputPath: string,
) {
  const fs = yield* FileSystem.FileSystem;
  const sourcePath = join(configDir, "agents.start.md");

  const contents = (yield* fs.exists(sourcePath))
    ? yield* fs.readFileString(sourcePath).pipe(
        Effect.flatMap((text) => stripFrontmatter(sourcePath, text)),
        Effect.mapError((error) => new CliFailure({ exitCode: 1, message: error.message })),
      )
    : "";

  yield* Effect.gen(function* () {
    yield* fs.makeDirectory(dirname(outputPath), { recursive: true, mode: 0o700 });
    yield* fs.writeFileString(outputPath, contents, { mode: 0o600 });
    yield* fs.chmod(outputPath, 0o600);
  }).pipe(
    Effect.mapError(() => new CliFailure({ exitCode: 1, message: `cannot write ${outputPath}` })),
  );
});
