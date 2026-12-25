import { Effect, FileSystem, Schema } from "effect";
import { lstatSync, readFileSync } from "node:fs";
import { dirname, isAbsolute, join } from "node:path";
import { randomUUID } from "node:crypto";
import { toCliFailure } from "../lib/program.ts";
import { acquireDirectoryLock, lockOwnerAlive } from "../lib/lock.ts";
import { writeFileAtomicEffect } from "../lib/atomic-write.ts";
import {
  decide,
  normalizeProfile,
  Pending,
  Recorded,
  readyProfile,
  refusal,
  validateState,
  type Request,
} from "./selection.ts";

export { normalizeProfile } from "./selection.ts";

export const profileModelFile = () => join(import.meta.dirname, "profiles.json");

const markerPath = (home: string) => join(home, ".config/dotfiles/profile");
const lockPath = (home: string) => join(home, ".dotfiles-profile.lock");
const maintenanceLockWaitMs = 15 * 60_000;
const PendingJson = Schema.fromJsonString(Pending);

function safe(path: string, directory: boolean, uid: number | undefined) {
  const info = lstatSync(path, { throwIfNoEntry: false });

  if (!info) {
    return false;
  }

  if (
    (directory ? !info.isDirectory() : !info.isFile() || info.nlink !== 1) ||
    (uid !== undefined && info.uid !== uid) ||
    (info.mode & 0o022) !== 0
  ) {
    throw new Error(
      `unsafe ${directory ? "directory" : "file"}: ${path}; check ownership and links, then ${directory ? "chmod go-w" : "chmod 600"} ${path}`,
    );
  }

  return true;
}

const inspect = Effect.fn("inspectProfile")(function* (
  path: string,
  uid: number | undefined = process.getuid?.(),
) {
  const { line, json } = yield* Effect.try({
    try: () => {
      if (!isAbsolute(path)) {
        throw new Error("absolute HOME required");
      }

      safe(dirname(dirname(path)), true, uid);
      safe(dirname(path), true, uid);

      const read = (file: string) =>
        safe(file, false, uid) ? readFileSync(file, "utf8") : undefined;

      return { line: read(path), json: read(`${path}.pending`) };
    },
    catch: (cause) => refusal(`profile marker is missing or unsafe: ${String(cause)}`, 3, cause),
  });

  const recorded =
    line === undefined
      ? undefined
      : yield* Schema.decodeUnknownEffect(Recorded)(line.replace(/\r?\n$/, "")).pipe(
          Effect.mapError((cause) =>
            refusal(`corrupt profile marker: ${path}; inspect the saved selection`, 3, cause),
          ),
        );

  const pending =
    json === undefined
      ? undefined
      : yield* Schema.decodeEffect(PendingJson, { onExcessProperty: "error" })(json).pipe(
          Effect.mapError((cause) =>
            refusal(`corrupt ${path}.pending; inspect the interrupted switch`, 3, cause),
          ),
        );

  return { recorded, pending };
});

export const readPersistedProfile = Effect.fn("readPersistedProfile")(function* (
  path: string,
  expectedUid?: number,
) {
  const profile = yield* readyProfile(yield* inspect(path, expectedUid));

  if (!profile) {
    return yield* refusal(`profile marker is missing or unsafe: ${path}`, 3);
  }

  return profile;
});

export const resolveProfile = Effect.fn("resolveProfile")(function* (
  requested: string | undefined,
  env: NodeJS.ProcessEnv = process.env,
  expectedUid?: number,
) {
  const path = env.DOTFILES_PROFILE_FILE ?? markerPath(env.HOME ?? "");
  const recorded = yield* readyProfile(yield* inspect(path, expectedUid));

  if (!recorded && env.DOTFILES_PROFILE_FILE !== undefined) {
    return yield* refusal(`profile marker is missing or unsafe: ${path}`, 3);
  }

  return yield* normalizeProfile(requested ?? recorded ?? env.DOTFILES_PROFILE ?? "base");
});

const homeDirectory = Effect.fn("profileHome")(function* () {
  const home = process.env.HOME;

  if (!home || !isAbsolute(home)) {
    return yield* refusal("absolute HOME is required", 3);
  }

  return home;
});

export const preflight = Effect.fn("preflightProfile")(function* (request: Request) {
  const state = yield* inspect(markerPath(yield* homeDirectory()));

  return (yield* decide(state, request)).target;
});

const checkDelegation = Effect.fn("checkProfileDelegation")(function* (
  home: string,
  target: string | undefined,
  step: "apply" | "sync",
  env: NodeJS.ProcessEnv = process.env,
) {
  const id = env.DOTFILES_PROFILE_RUN;

  if (!id) {
    return false;
  }

  const lock = lockPath(home);

  const valid = yield* Effect.try({
    try: () =>
      safe(lock, true, process.getuid?.()) &&
      lockOwnerAlive(lock) &&
      readFileSync(join(lock, "step"), "utf8") === `${id}:${step}:${target}`,
    catch: (cause) => refusal("profile installer lock is unavailable", 3, cause),
  });

  if (!valid) {
    return yield* refusal("profile installer delegation is invalid", 3);
  }

  return true;
});

export const syncProfile = Effect.fn("syncProfile")(function* (expected: string | undefined) {
  const home = yield* homeDirectory();
  const state = yield* inspect(markerPath(home));
  yield* validateState(state);

  if (yield* checkDelegation(home, expected, "sync")) {
    if (
      !expected ||
      state.recorded !== expected ||
      (state.pending && state.pending.to !== expected)
    ) {
      return yield* refusal("installer selection does not match the saved profile", 3);
    }

    return yield* normalizeProfile(expected);
  }

  const profile = yield* readyProfile(state);

  if (!profile) {
    return yield* refusal("a saved profile is required", 3);
  }

  return profile;
});

const lockHome = Effect.fn("lockProfileHome")(function* (home: string, waitMs: number) {
  if (!isAbsolute(home)) {
    return yield* refusal("absolute HOME is required", 3);
  }

  const lock = lockPath(home);
  yield* Effect.acquireRelease(
    Effect.try({
      try: () => {
        safe(lock, true, process.getuid?.());

        return acquireDirectoryLock(lock, { waitMs });
      },
      catch: (cause) => refusal(`cannot acquire profile lock: ${String(cause)}`, 3, cause),
    }),
    (release) => Effect.sync(release),
  );

  return lock;
});

export function withProfileSync<T>(
  env: NodeJS.ProcessEnv,
  expected: string | undefined,
  sync: () => T,
): T {
  return Effect.runSync(
    Effect.scoped(
      Effect.gen(function* () {
        const home = env.HOME ?? "";

        if (!(yield* checkDelegation(home, expected, "sync", env))) {
          yield* lockHome(home, 0);
        }

        return yield* Effect.try({ try: sync, catch: toCliFailure });
      }),
    ),
  );
}

export const beginProfile = Effect.fn("beginProfile")(function* (request: Request) {
  const home = yield* homeDirectory();
  const path = markerPath(home);
  const fs = yield* FileSystem.FileSystem;
  const lock = yield* lockHome(home, request.maintenance ? maintenanceLockWaitMs : 0);
  const state = yield* inspect(path);
  const { target, change } = yield* decide(state, request);
  const pending = `${path}.pending`;

  if (change && !state.pending) {
    yield* writeFileAtomicEffect(pending, `${yield* Schema.encodeEffect(PendingJson)(change)}\n`);
  }

  const delegate = Effect.fn("delegateProfileStep")(function* (step: "apply" | "sync") {
    const id = randomUUID();
    yield* writeFileAtomicEffect(join(lock, "step"), `${id}:${step}:${target}`);

    return { DOTFILES_PROFILE_RUN: id };
  });

  const assertState = Effect.fn("assertProfileState")(function* (recorded: typeof state.recorded) {
    const current = yield* inspect(path);

    if (
      current.recorded !== recorded ||
      current.pending?.from !== change?.from ||
      current.pending?.to !== change?.to
    ) {
      return yield* refusal("profile changed during installation", 3);
    }
  });

  const publish = Effect.gen(function* () {
    yield* assertState(state.recorded);

    if (state.recorded !== target) {
      yield* writeFileAtomicEffect(path, `${target}\n`);

      return true;
    }

    return false;
  });

  const finish = Effect.gen(function* () {
    yield* assertState(target);

    if (change) {
      yield* fs.remove(pending);
    }
  });

  const initial = state.recorded === undefined;

  return {
    target,
    change,
    delegate,
    initial,
    finish,
    selectInitial: initial ? publish : Effect.succeed(false),
    publish: initial ? assertState(target) : publish,
  };
});

export const dotfilesTarget = Effect.fn("dotfilesTarget")(function* (
  requested: string | undefined,
) {
  const home = yield* homeDirectory();

  if (yield* checkDelegation(home, requested, "apply")) {
    const state = yield* inspect(markerPath(home));
    yield* validateState(state);

    if (!requested || (state.pending?.to ?? state.recorded) !== requested) {
      return yield* refusal("unexpected installer target", 3);
    }

    return {
      target: yield* normalizeProfile(requested),
      change: state.pending,
      selectInitial: Effect.void,
      publish: Effect.void,
    };
  }

  return yield* beginProfile({ requested: requested ?? (yield* resolveProfile(undefined)) });
});
