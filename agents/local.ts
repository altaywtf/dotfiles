import { lstatSync, type Stats } from "node:fs";
import { join } from "node:path";
import { Schema } from "effect";

import { ClosedStruct, decodeOrThrow, readJsonFile } from "./decode.ts";

const CATEGORY_FIELDS = {
  mcps: Schema.optionalKey(Schema.Json),
  plugins: Schema.optionalKey(Schema.Json),
};

export const LayerDocument = ClosedStruct(CATEGORY_FIELDS, {
  notObject: "expected an object",
  unsupported: (keys) =>
    `unsupported keys ${keys}; expected ${Object.keys(CATEGORY_FIELDS).join(", ")}`,
});

const LocalDocument = ClosedStruct(
  { ...CATEGORY_FIELDS, skills: Schema.optionalKey(Schema.Json) },
  {
    notObject: "expected an object",
    unsupported: (keys) =>
      `unsupported keys ${keys}; expected ${Object.keys(CATEGORY_FIELDS).join(", ")}`,
  },
);

export type LocalOverlay = {
  path: string;
  document: typeof LocalDocument.Type;
};

export function checkLocalFile(path: string, info: Stats) {
  if (!info.isFile()) {
    throw new Error(`${path} must be a regular file`);
  }

  if (info.uid !== process.getuid?.()) {
    throw new Error(`${path} must be owned by the current user`);
  }

  if ((info.mode & 0o022) !== 0) {
    throw new Error(`${path} must not be group or world writable`);
  }
}

export function readLocalOverlay(repoDir: string): LocalOverlay | undefined {
  const path = join(repoDir, "agents", "local.json");
  const info = lstatSync(path, { throwIfNoEntry: false });

  if (!info) {
    return undefined;
  }

  checkLocalFile(path, info);

  const label = `Invalid local agent overlay at ${path}`;

  return {
    path,
    document: decodeOrThrow(
      LocalDocument,
      readJsonFile(path, label),
      (detail) => `${label}: ${detail}`,
    ),
  };
}
