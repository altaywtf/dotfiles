import { Effect, Schema, SchemaTransformation } from "effect";
import { sanitizeDiagnostic } from "../lib/diagnostics.ts";
import { facts, Selection } from "../profiles/selection.ts";

import { writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";

export const HARNESSES = ["claude", "codex"] as const;

export function isPersonalProfile(profile: string) {
  return facts(Schema.decodeUnknownSync(Selection)(profile)).personal;
}

export function isDevboxProfile(profile: string) {
  return facts(Schema.decodeUnknownSync(Selection)(profile)).devbox;
}

export function isWorkstationProfile(profile: string) {
  return facts(Schema.decodeUnknownSync(Selection)(profile)).workstation;
}

export const Harness = Schema.Literals(HARNESSES);

export type Harness = typeof Harness.Type;

export const PLUGIN_HARNESSES = [...HARNESSES, "opencode"] as const;

export type PluginHarness = (typeof PLUGIN_HARNESSES)[number];

const NAME_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;
const RESERVED_NAMES = new Set(["__proto__", "constructor", "prototype"]);

export function safeName(message: string) {
  return Schema.String.annotate({ message }).check(
    Schema.isPattern(NAME_PATTERN, { message }),
    Schema.makeFilter((name: string) => !RESERVED_NAMES.has(name), { message }),
  );
}

export const SafeName = safeName("must be a safe name");

function harnessSet<const Input extends string, const H extends Input>(
  accepted: readonly [Input, ...Array<Input>],
  harnesses: readonly [H, ...Array<H>],
  message: string,
) {
  const literal = Schema.Literals(accepted);

  return Schema.Array(literal.annotate({ message }))
    .annotate({ message })
    .check(Schema.isMinLength(1, { message }), Schema.isUnique({ message }))
    .pipe(
      Schema.decodeTo(
        Schema.Array(Schema.Literals(harnesses)),
        SchemaTransformation.transform({
          decode: (selected: ReadonlyArray<Input>): ReadonlyArray<H> =>
            harnesses.filter((harness) => selected.includes(harness)),
          encode: (selected: ReadonlyArray<H>): ReadonlyArray<Input> => selected,
        }),
      ),
    )
    .annotateKey({ messageMissingKey: message });
}

function manifestHarnesses<const H extends string>(harnesses: readonly [H, ...Array<H>]) {
  return harnessSet(
    harnesses,
    harnesses,
    `harnesses must be a unique non-empty subset of ${harnesses.join(", ")}`,
  ).pipe(Schema.withDecodingDefaultKey(Effect.succeed(harnesses)));
}

export const ManifestHarnesses = manifestHarnesses(HARNESSES);
export const PluginManifestHarnesses = manifestHarnesses(PLUGIN_HARNESSES);

const savedHarnesses = [...PLUGIN_HARNESSES, "antigravity"] as const;
const membership = "harnesses must be an explicit unique non-empty subset of ";

export const PluginLockedHarnesses = harnessSet(
  savedHarnesses,
  PLUGIN_HARNESSES,
  membership + PLUGIN_HARNESSES.join(", "),
);

export const McpLockedHarnesses = harnessSet(
  savedHarnesses,
  HARNESSES,
  membership + HARNESSES.join(", "),
);

export type SyncFailure = {
  diagnostic: string;
  summary: string;
};

export type Session = {
  runtime: Runtime;
  repoDir: string;
  profile: string;
  available: ReadonlyArray<PluginHarness>;
  update: boolean;
};

export function runHarness(
  runtime: Runtime,
  label: string,
  binary: string,
  args: ReadonlyArray<string>,
  failures: Array<SyncFailure>,
): boolean {
  writeLine(runtime.stdout, `${label}: ${binary} ${args.join(" ")}`);
  const result = runtime.run(binary, args, { stdout: "capture", stderr: "capture" });

  if (result.status !== 0) {
    failures.push({
      diagnostic: sanitizeDiagnostic(`${result.stdout}\n${result.stderr}`),
      summary: `${label}: ${args.join(" ")} (exit ${result.status})`,
    });
  }

  return result.status === 0;
}

export function reportSyncFailures(
  runtime: Runtime,
  failures: ReadonlyArray<SyncFailure>,
  subject: string,
): 1 {
  const noun = failures.length === 1 ? "failure" : "failures";
  writeLine(runtime.stderr, `${subject} sync failed with ${failures.length} ${noun}:`);

  for (const failure of failures) {
    writeLine(runtime.stderr, `  - ${failure.summary}`);

    for (const line of failure.diagnostic.split("\n")) {
      if (line.length > 0) {
        writeLine(runtime.stderr, `    ${line}`);
      }
    }
  }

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
