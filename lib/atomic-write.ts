import { chmodSync, mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { Effect, FileSystem } from "effect";

export function writeFileAtomic(path: string, contents: string, mode = 0o600): void {
  const directory = dirname(path);
  mkdirSync(directory, { recursive: true });
  const temporaryDirectory = mkdtempSync(join(directory, ".atomic-"));
  const temporary = join(temporaryDirectory, basename(path));

  try {
    writeFileSync(temporary, contents, { mode });
    chmodSync(temporary, mode);
    renameSync(temporary, path);
  } finally {
    rmSync(temporaryDirectory, { force: true, recursive: true });
  }
}

export const writeFileAtomicEffect = Effect.fn("writeFileAtomic")(function* (
  path: string,
  contents: string,
  mode: number = 0o600,
) {
  const fs = yield* FileSystem.FileSystem;
  const directory = dirname(path);
  yield* fs.makeDirectory(directory, { recursive: true });

  yield* Effect.scoped(
    Effect.gen(function* () {
      const temporaryDirectory = yield* fs.makeTempDirectoryScoped({
        directory,
        prefix: ".atomic-",
      });

      const temporary = join(temporaryDirectory, basename(path));
      yield* fs.writeFileString(temporary, contents, { mode });
      yield* fs.chmod(temporary, mode);
      yield* fs.rename(temporary, path);
    }),
  );
});
