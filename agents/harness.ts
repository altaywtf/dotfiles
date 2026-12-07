import { Effect, Schema, SchemaTransformation } from "effect";

import type { AgentLayer } from "../profiles/model.ts";
import { writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";

export const HARNESSES = ["claude", "codex"] as const;

export const Harness = Schema.Literals(HARNESSES);

export type Harness = typeof Harness.Type;

export const PLUGIN_HARNESSES = [...HARNESSES, "grok-build", "antigravity"] as const;

export type PluginHarness = (typeof PLUGIN_HARNESSES)[number];

export const HARNESS_INFO: Record<Harness, { binary: string; label: string }> = {
  claude: { binary: "claude", label: "Claude Code" },
  codex: { binary: "codex", label: "Codex" },
};

const NAME_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;
const RESERVED_NAMES = new Set(["__proto__", "constructor", "prototype"]);

export function safeName(message: string) {
  return Schema.String.annotate({ message }).check(
    Schema.isPattern(NAME_PATTERN, { message }),
    Schema.makeFilter((name: string) => !RESERVED_NAMES.has(name), { message }),
  );
}

export const SafeName = safeName("must be a safe name");

function harnessSet<const H extends string>(harnesses: readonly [H, ...Array<H>], message: string) {
  const literal = Schema.Literals(harnesses);

  return Schema.Array(literal.annotate({ message }))
    .annotate({ message })
    .check(Schema.isMinLength(1, { message }), Schema.isUnique({ message }))
    .pipe(
      Schema.decodeTo(
        Schema.Array(literal),
        SchemaTransformation.transform({
          decode: (selected: ReadonlyArray<H>): ReadonlyArray<H> =>
            harnesses.filter((harness) => selected.includes(harness)),
          encode: (selected: ReadonlyArray<H>) => selected,
        }),
      ),
    )
    .annotateKey({ messageMissingKey: message });
}

function harnessSchemas<const H extends string>(harnesses: readonly [H, ...Array<H>]) {
  const list = harnesses.join(", ");

  return {
    manifest: harnessSet(harnesses, `harnesses must be a unique non-empty subset of ${list}`).pipe(
      Schema.withDecodingDefaultKey(Effect.succeed(harnesses)),
    ),
    locked: harnessSet(
      harnesses,
      `harnesses must be an explicit unique non-empty subset of ${list}`,
    ),
  };
}

const agentHarnesses = harnessSchemas(HARNESSES);

export const ManifestHarnesses = agentHarnesses.manifest;

export const LockedHarnesses = agentHarnesses.locked;

const pluginHarnesses = harnessSchemas(PLUGIN_HARNESSES);

export const PluginManifestHarnesses = pluginHarnesses.manifest;

export const PluginLockedHarnesses = pluginHarnesses.locked;

export function harnessPresent(runtime: Runtime): boolean {
  return HARNESSES.some((harness) => runtime.commandExists(HARNESS_INFO[harness].binary));
}

export type SyncFailure = {
  diagnostic: string;
  summary: string;
};

export function reportSyncFailures(
  runtime: Runtime,
  failures: ReadonlyArray<SyncFailure>,
  subject: string,
  nouns: readonly [string, string],
  kind: string,
): 1 {
  const noun = failures.length === 1 ? nouns[0] : nouns[1];
  writeLine(runtime.stderr, `${subject} failed for ${failures.length} ${noun}:`);

  for (const failure of failures) {
    writeLine(runtime.stderr, `  - ${failure.summary}`);

    for (const line of failure.diagnostic.split("\n")) {
      if (line.length > 0) {
        writeLine(runtime.stderr, `    ${line}`);
      }
    }
  }

  writeLine(runtime.stderr, `Fix the reported ${kind} failures, then rerun sync.`);

  return 1;
}

export type SyncArgs =
  | { kind: "run"; profile?: string; update: boolean }
  | { kind: "help" }
  | { kind: "error"; message: string };

export function parseSyncArgs(
  args: ReadonlyArray<string>,
  usage: string,
  allowUpdate: boolean,
): SyncArgs {
  let profile: string | undefined;
  let update = false;

  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index];

    if (allowUpdate && arg === "--update") {
      update = true;
      continue;
    }

    if (arg === "--profile") {
      if (profile !== undefined) {
        return { kind: "error", message: `${usage}\n--profile may be provided only once` };
      }

      const value = args[index + 1];

      if (value === undefined) {
        return { kind: "error", message: `${usage}\n--profile requires a value` };
      }

      profile = value;
      index += 1;
      continue;
    }

    if (arg === "--help" || arg === "-h") {
      return { kind: "help" };
    }

    return { kind: "error", message: `${usage}\nUnknown argument: ${arg}` };
  }

  return { kind: "run", profile, update };
}

export function composeLayers<T, Layer extends string = AgentLayer>(
  selected: ReadonlyArray<Layer>,
  manifests: ReadonlyMap<Layer, ReadonlyArray<T>>,
  keyOf: (entry: T) => string,
  conflictMessage: (key: string) => string,
): Array<T> {
  const seen = new Map<string, string>();
  const entries: Array<T> = [];

  for (const entry of selected.flatMap((layer) => manifests.get(layer) ?? [])) {
    const key = keyOf(entry);
    const serialized = JSON.stringify(entry);
    const previous = seen.get(key);

    if (previous === serialized) {
      continue;
    }

    if (previous !== undefined) {
      throw new Error(conflictMessage(key));
    }

    seen.set(key, serialized);
    entries.push(entry);
  }

  return entries;
}
