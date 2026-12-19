import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { Schema } from "effect";

const fixture = Schema.fromJsonString(
  Schema.Record(Schema.String, Schema.Record(Schema.String, Schema.Json)),
);

type FixtureEntries = { skills?: unknown; plugins?: unknown; mcps?: unknown };

export function writeLayer(root: string, layer: string, entries: FixtureEntries) {
  const path = join(root, "agents/layers.json");
  const catalog = existsSync(path) ? Schema.decodeSync(fixture)(readFileSync(path, "utf8")) : {};
  writeFileSync(
    path,
    JSON.stringify({
      developer: {},
      workstation: {},
      devbox: {},
      personal: {},
      ...catalog,
      [layer]: { ...catalog[layer], ...entries },
    }),
  );
}
