import { Schema } from "effect";
import type { Adapter } from "./adapters/adapter.ts";
import { ADAPTERS } from "./adapters/registry.ts";
import { decodeOr } from "./decode.ts";
import {
  type PluginHarness,
  reportSyncFailures,
  runHarness,
  type Session,
  type SyncFailure,
} from "./harness.ts";
import {
  type LockKind,
  managedLockLocation,
  type OverlayNames,
  readLockFile,
  readOverlayOwnership,
  writeLockFile,
} from "./lock.ts";
import { installs } from "./recovery.ts";
import { writeLine } from "./runtime.ts";

type HarnessOwned<H extends string = string> = { harnesses: ReadonlyArray<H> };

function staleEntries<P extends HarnessOwned, C extends HarnessOwned>(
  previous: ReadonlyArray<P>,
  current: ReadonlyArray<C>,
  keyOf: (entry: P | C) => string,
): Array<P> {
  const currentByKey = new Map(current.map((entry) => [keyOf(entry), entry]));
  const stale: Array<P> = [];

  for (const owned of previous) {
    const next = currentByKey.get(keyOf(owned));

    if (next === undefined) {
      stale.push(owned);
      continue;
    }

    const dropped = owned.harnesses.filter((harness) => !next.harnesses.includes(harness));

    if (dropped.length > 0) {
      stale.push({ ...owned, harnesses: dropped });
    }
  }

  return stale;
}

function presentHarnessEntries<T extends HarnessOwned>(
  available: ReadonlyArray<string>,
  entries: ReadonlyArray<T>,
): Array<T> {
  return entries.flatMap((entry) => {
    const harnesses = entry.harnesses.filter((harness) => available.includes(harness));

    return harnesses.length > 0 ? [{ ...entry, harnesses }] : [];
  });
}

function retainAbsentEntries<P extends HarnessOwned, C extends HarnessOwned>(
  available: ReadonlyArray<string>,
  previous: ReadonlyArray<P>,
  current: ReadonlyArray<C>,
  keyOf: (entry: P | C) => string,
): Array<P> {
  const currentByKey = new Map(current.map((entry) => [keyOf(entry), entry]));
  const leftover: Array<P> = [];

  for (const owned of previous) {
    const next = currentByKey.get(keyOf(owned));

    if (next === undefined) {
      continue;
    }

    const absent = owned.harnesses.filter(
      (harness) => next.harnesses.includes(harness) && !available.includes(harness),
    );

    if (absent.length > 0) {
      leftover.push({ ...owned, harnesses: absent });
    }
  }

  return leftover;
}

export function mergeLockEntries<H extends string, T extends HarnessOwned<H>>(
  order: ReadonlyArray<H>,
  current: ReadonlyArray<T>,
  leftover: ReadonlyArray<T>,
  keyOf: (entry: T) => string,
): Array<T> {
  const byKey = new Map(
    current.map((entry) => [keyOf(entry), { ...entry, harnesses: [...entry.harnesses] }]),
  );

  for (const extra of leftover) {
    const existing = byKey.get(keyOf(extra));

    if (existing === undefined) {
      byKey.set(keyOf(extra), { ...extra, harnesses: [...extra.harnesses] });
      continue;
    }

    existing.harnesses = order.filter(
      (harness) => existing.harnesses.includes(harness) || extra.harnesses.includes(harness),
    );
  }

  return [...byKey.values()];
}

type OwnershipPlan<T> = { removals: Array<T>; nextLock: (deferred: ReadonlyArray<T>) => Array<T> };

export function planOwnership<H extends string, T extends HarnessOwned<H>>(options: {
  order: ReadonlyArray<H>;
  previous: ReadonlyArray<T>;
  selected: ReadonlyArray<T>;
  available: ReadonlyArray<H>;
  keyOf: (entry: T) => string;
}): OwnershipPlan<T> {
  const { order, previous, selected, available, keyOf } = options;
  const applied = presentHarnessEntries(available, selected);
  const retained = retainAbsentEntries(available, previous, selected, keyOf);

  return {
    removals: staleEntries(previous, selected, keyOf),
    nextLock: (deferred) => mergeLockEntries(order, applied, [...deferred, ...retained], keyOf),
  };
}

const LockDocument = Schema.StructWithRest(Schema.Struct({ version: Schema.Literal(1) }), [
  Schema.Record(Schema.String, Schema.Json),
]);

type Cli = NonNullable<Adapter["cli"]>;

export type Category<H extends PluginHarness, T extends HarnessOwned<H>> = {
  kind: LockKind;
  noun: "plugin" | "MCP";
  order: ReadonlyArray<H>;
  keyOf: (entry: T) => string;
  decode: (value: Schema.Json, label: string) => T;
  uninstall: (cli: Cli, entry: T) => Array<string>;
  alreadyUninstalled?: (cli: Cli, output: string) => boolean;
};

export type Ledger<T extends Schema.Json> = {
  previous: ReadonlyArray<T>;
  retained: ReadonlyArray<T>;
  failures: Array<SyncFailure>;
  begin: ReturnType<typeof installs<T>>["begin"];
};

function readEntries<H extends PluginHarness, T extends HarnessOwned<H>>(
  lockPath: string,
  { kind, noun, keyOf, decode }: Category<H, T>,
): Array<T> | undefined {
  const parsed = readLockFile(lockPath, noun);

  if (parsed === undefined) {
    return undefined;
  }

  const label = `Invalid managed ${noun} lock at ${lockPath}`;
  const message = `${label}: expected version 1 and ${kind} as an array`;
  const document = decodeOr(LockDocument, parsed, message);

  const entries = decodeOr(Schema.Array(Schema.Json), document[kind] ?? null, message).map(
    (entry) => decode(entry, label),
  );

  if (new Set(entries.map(keyOf)).size !== entries.length) {
    throw new Error(`${label}: every ${noun} must be unique`);
  }

  return entries.filter((entry) => entry.harnesses.length > 0);
}

function removeStale<H extends PluginHarness, T extends HarnessOwned<H>>(
  { runtime, available }: Session,
  { noun, keyOf, uninstall, alreadyUninstalled }: Category<H, T>,
  stale: ReadonlyArray<T>,
  failures: Array<SyncFailure>,
  removed: (entry: T) => void,
): Array<T> {
  return stale.flatMap((entry) => {
    const deferred = entry.harnesses.filter((harness) => {
      const { label, cli } = ADAPTERS[harness];

      if (!cli) {
        return false;
      }

      if (!available.includes(harness)) {
        writeLine(
          runtime.stdout,
          `Skipping ${label} ${noun} removal: '${cli.binary}' is not installed`,
        );

        return true;
      }

      writeLine(runtime.stdout, `Removing stale managed ${noun}: ${keyOf(entry)} from ${label}`);
      const problems: Array<SyncFailure> = [];

      if (!runHarness(runtime, label, cli.binary, uninstall(cli, entry), problems)) {
        if (!problems.some(({ diagnostic }) => alreadyUninstalled?.(cli, diagnostic))) {
          failures.push(...problems);

          return true;
        }

        writeLine(runtime.stdout, `${label}: ${keyOf(entry)} is already uninstalled`);
      }

      removed({ ...entry, harnesses: [harness] });

      return false;
    });

    return deferred.length > 0 ? [{ ...entry, harnesses: deferred }] : [];
  });
}

export function syncOwned<H extends PluginHarness, T extends HarnessOwned<H> & Schema.Json>(
  session: Session,
  category: Category<H, T>,
  selection: { entries: ReadonlyArray<T>; localNames?: OverlayNames },
  apply: (ledger: Ledger<T>) => void,
): number {
  const { runtime, repoDir } = session;
  const { kind, noun, order, keyOf } = category;
  const lockPath = managedLockLocation(runtime.env, kind);
  const saved = readEntries(lockPath, category);

  const journal = installs<T>(
    runtime,
    lockPath,
    (value) => category.decode(value, `Invalid ${noun} install recovery entry`),
    (entry) => `${keyOf(entry)}:${entry.harnesses.join(",")}`,
    (entry) =>
      entry.harnesses.length === 0 ||
      Boolean(
        saved?.some(
          (old) =>
            keyOf(old) === keyOf(entry) &&
            entry.harnesses.every((harness) => old.harnesses.includes(harness)),
        ),
      ),
    {
      repoDir,
      names: selection.localNames,
      name: keyOf,
      previous: readOverlayOwnership(lockPath),
    },
  );

  const previous = mergeLockEntries(order, saved ?? [], journal.recovered, keyOf);
  const initial = saved === undefined && journal.recovered.length === 0;
  const { kept, next } = journal.overlay;
  const retained = previous.filter((entry) => kept.has(keyOf(entry)));
  const available = order.filter((harness) => session.available.includes(harness));
  const failures: Array<SyncFailure> = [];

  const plan = planOwnership<H, T>({
    order,
    selected: selection.entries,
    available,
    keyOf,
    previous: previous.filter((entry) => !kept.has(keyOf(entry))),
  });

  const report = () => reportSyncFailures(runtime, failures, noun === "MCP" ? "MCP" : "Plugin");

  apply({
    previous,
    retained,
    failures,
    begin: (entry, presence) => journal.begin(entry, presence),
  });

  if (failures.length > 0) {
    return report();
  }

  if (initial) {
    if (available.length === 0) {
      writeLine(runtime.stdout, `No managed ${noun} lock found; skipping ownership initialization`);

      return 0;
    }

    writeLine(
      runtime.stdout,
      `Initializing managed ${noun} lock without removing existing ${noun}s`,
    );
  }

  const deferred = removeStale(session, category, plan.removals, failures, (entry) =>
    journal.removed(entry),
  );

  if (failures.length > 0) {
    return report();
  }

  writeLockFile(lockPath, {
    version: 1,
    [kind]: mergeLockEntries(order, plan.nextLock(deferred), retained, keyOf),
    ...(next && { overlays: next }),
  });
  journal.finish();

  return 0;
}
