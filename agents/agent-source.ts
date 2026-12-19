import { Console, Effect, FileSystem, Option, type PlatformError } from "effect";
import { homedir } from "node:os";
import { isAbsolute, join, resolve } from "node:path";
import { CliFailure, fail, isCliFailure } from "../lib/program.ts";
import { agentSourceLinks } from "./agent-source-links.ts";
import { writeFileAtomicEffect } from "../lib/atomic-write.ts";

const settingName = "agent-source";

export const agentSourcePath = (path: string) =>
  path === "~" || path.startsWith("~/") ? join(homedir(), path.slice(1)) : resolve(path);

export const prepareAgentSource = Effect.fn("prepareAgentSource")(function* (
  configDir: string,
  input?: string,
) {
  if (input === undefined) {
    return { source: yield* readAgentSource(configDir), save: Effect.void };
  }

  const fs = yield* FileSystem.FileSystem;
  const source = agentSourcePath(input);
  const info = yield* fs.stat(source).pipe(Effect.option);

  if (Option.isNone(info) || info.value.type !== "Directory") {
    return yield* fail(`agent source must be an existing directory: ${source}`, 2);
  }

  const save = Effect.gen(function* () {
    yield* fs.makeDirectory(configDir, { recursive: true, mode: 0o700 });
    yield* writeFileAtomicEffect(join(configDir, settingName), `${source}\n`);
  }).pipe(Effect.mapError(asCliFailure));

  return { source: Option.some(source), save };
}, Effect.mapError(asCliFailure));

const readAgentSource = Effect.fn("readAgentSource")(function* (configDir: string) {
  const fs = yield* FileSystem.FileSystem;
  const path = join(configDir, settingName);

  if (!(yield* fs.exists(path))) {
    return Option.none<string>();
  }

  const info = yield* fs.stat(path);

  if (info.type !== "File") {
    return yield* fail(`${path} must be a regular file`);
  }

  if (Option.getOrUndefined(info.uid) !== process.getuid?.()) {
    return yield* fail(`${path} must be owned by the current user`);
  }

  if ((info.mode & 0o022) !== 0) {
    return yield* fail(`${path} must not be group or other writable`);
  }

  const source = (yield* fs.readFileString(path)).trim();

  if (!isAbsolute(source)) {
    return yield* fail(`${path} must hold an absolute directory path`);
  }

  const sourceInfo = yield* fs.stat(source).pipe(Effect.option);

  if (Option.isNone(sourceInfo) || sourceInfo.value.type !== "Directory") {
    return yield* fail(`agent source from ${path} is not a directory: ${source}`);
  }

  return Option.some(source);
});

export const linkAgentSource = Effect.fn("linkAgentSource")(function* (
  configDir: string,
  source: Option.Option<string>,
  dryRun: boolean,
) {
  const fs = yield* FileSystem.FileSystem;

  if (Option.isNone(source)) {
    return;
  }

  if (!dryRun) {
    yield* fs.makeDirectory(configDir, { recursive: true, mode: 0o700 });
  }

  for (const [name, sourceName] of agentSourceLinks) {
    const destination = join(configDir, name);
    const target = join(source.value, sourceName);
    const current = yield* fs.readLink(destination).pipe(Effect.option);
    const targetExists = yield* fs.exists(target);

    if (!targetExists) {
      if (Option.isSome(current)) {
        if (dryRun) {
          yield* Console.log(`would remove stale agent source link ${destination}`);
        } else {
          yield* fs.remove(destination);
        }
      }

      continue;
    }

    if (Option.isSome(current) && current.value === target) {
      continue;
    }

    if (Option.isNone(current) && (yield* fs.exists(destination))) {
      return yield* fail(
        `${destination} is a regular file; remove it to link ${target} from the agent source`,
      );
    }

    if (dryRun) {
      yield* Console.log(`would link ${destination} -> ${target}`);
      continue;
    }

    if (Option.isSome(current)) {
      yield* fs.remove(destination);
    }

    yield* fs.symlink(target, destination);
  }
}, Effect.mapError(asCliFailure));

function asCliFailure(error: CliFailure | PlatformError.PlatformError): CliFailure {
  return isCliFailure(error)
    ? error
    : new CliFailure({ exitCode: 1, message: `agent source: ${String(error)}` });
}
