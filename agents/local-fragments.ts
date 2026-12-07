import { Console, Effect, FileSystem, Option } from "effect";
import { join } from "node:path";
import { CliFailure, fail } from "../lib/program.ts";

export const validateLocalAgentFragments = Effect.fn("validateLocalAgentFragments")(function* (
  configDir: string,
  dryRun = false,
) {
  const fs = yield* FileSystem.FileSystem;

  for (const path of [
    join(configDir, "claude-automode.json"),
    join(configDir, "claude-settings.json"),
    join(configDir, "codex.json"),
    join(configDir, "codex.rules"),
  ]) {
    const link = yield* fs.readLink(path).pipe(Effect.option);
    const exists = yield* fs.exists(path);

    if (Option.isSome(link) && !exists) {
      return yield* fail(`local agent fragment link is broken: ${path}`);
    }

    if (!exists) {
      continue;
    }

    const info = yield* fs.stat(path).pipe(
      Effect.mapError(
        () =>
          new CliFailure({
            exitCode: 1,
            message: `cannot inspect local agent fragment: ${path}`,
          }),
      ),
    );

    if (info.type !== "File") {
      return yield* fail(`local agent fragment must resolve to a regular file: ${path}`);
    }

    if (Option.getOrUndefined(info.uid) !== process.getuid?.()) {
      return yield* fail(`local agent fragment must be owned by the current user: ${path}`);
    }

    if ((info.mode & 0o022) !== 0) {
      return yield* fail(
        `local agent fragment must not grant group or other write access: ${path}`,
      );
    }

    if ((info.mode & 0o077) !== 0) {
      if (dryRun) {
        yield* Console.warn(`would restrict local agent fragment to owner-only access: ${path}`);
        continue;
      }

      yield* fs.chmod(path, info.mode & 0o700).pipe(
        Effect.mapError(
          () =>
            new CliFailure({
              exitCode: 1,
              message: `cannot restrict local agent fragment: ${path}`,
            }),
        ),
      );
      yield* Console.warn(`restricted local agent fragment to owner-only access: ${path}`);
    }
  }
});
