import { realpathSync, rmSync } from "node:fs";
import { Schema } from "effect";
import { decodeOr } from "./decode.ts";
import {
  guardOverlay,
  type OverlayNames,
  type OverlayOwnership,
  readLockFile,
  writeLockFile,
} from "./lock.ts";
import { writeLine, type Runtime } from "./runtime.ts";

const Journal = Schema.Array(
  Schema.Struct({
    state: Schema.Literals(["attempted", "installed"]),
    entry: Schema.Json,
    checkout: Schema.optionalKey(Schema.String),
  }),
);

export type Presence = "present" | "absent" | "unknown";

export function installs<T extends Schema.Json>(
  runtime: Runtime,
  lock: string,
  decode: (value: Schema.Json) => T,
  key: (entry: T) => string,
  managed: (entry: T) => boolean,
  local: {
    repoDir: string;
    names: OverlayNames;
    name: (entry: T) => string;
    previous: OverlayOwnership | undefined;
  },
) {
  const path = `${lock}.installs`;

  const saved = decodeOr(
    Journal,
    readLockFile(path, "install recovery") ?? [],
    `Invalid install recovery file at ${path}`,
  );

  const records = new Map<
    string,
    { state: "attempted" | "installed"; entry: T; checkout?: string }
  >();

  const checkout = realpathSync(local.repoDir);
  const owners = { ...local.previous };
  const recovered: Array<T> = [];

  for (const record of saved) {
    const entry = decode(record.entry);

    if (managed(entry)) {
      continue;
    }

    records.set(key(entry), { ...record, entry });

    if (record.state === "installed") {
      recovered.push(entry);

      if (record.checkout) {
        owners[record.checkout] = [
          ...new Set([...(owners[record.checkout] ?? []), local.name(entry)]),
        ];
      }
    } else {
      writeLine(
        runtime.stderr,
        `Unconfirmed install: ${key(entry)}. Check it manually; skipping automatic cleanup.`,
      );
    }
  }

  function save(entry: T, state: "attempted" | "installed") {
    const scoped = local.names !== "preserve" && local.names?.includes(local.name(entry));
    records.set(key(entry), scoped ? { entry, state, checkout } : { entry, state });
    writeLockFile(path, [...records.values()]);
  }

  return {
    recovered,
    overlay: guardOverlay(owners, local.repoDir, local.names),
    removed(entry: T) {
      if (records.delete(key(entry))) {
        writeLockFile(path, [...records.values()]);
      }
    },
    begin(entry: T, presence: () => Presence) {
      if (managed(entry) || records.get(key(entry))?.state === "installed") {
        return;
      }

      const before = presence();

      if (before === "present") {
        return;
      }

      save(entry, "attempted");

      if (before === "absent") {
        return () => save(entry, "installed");
      }
    },
    finish() {
      if (saved.length || records.size) {
        rmSync(path, { force: true });
      }
    },
  };
}
