import { reportSyncFailures, type SyncFailure } from "./harness.ts";
import { writeLine, type Runtime } from "./runtime.ts";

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

export function reconcile<H extends string, T extends HarnessOwned<H>>(
  runtime: Runtime,
  options: {
    kind: "plugins" | "MCP";
    order: ReadonlyArray<H>;
    previous: ReadonlyArray<T> | undefined;
    selected: ReadonlyArray<T>;
    available: ReadonlyArray<H>;
    kept: ReadonlySet<string>;
    keyOf: (entry: T) => string;
    apply: (failures: Array<SyncFailure>) => void;
    remove: (stale: ReadonlyArray<T>, failures: Array<SyncFailure>) => Array<T>;
    commit: (entries: Array<T>) => void;
  },
): number {
  const { kind, order, previous, selected, available, keyOf } = options;
  const retained = (previous ?? []).filter((entry) => options.kept.has(keyOf(entry)));

  const plan = planOwnership({
    order,
    selected,
    available,
    keyOf,
    previous: (previous ?? []).filter((entry) => !options.kept.has(keyOf(entry))),
  });

  const failures: Array<SyncFailure> = [];

  const report = () =>
    kind === "plugins"
      ? reportSyncFailures(runtime, failures, "Plugin sync", ["failure", "failures"], "plugin")
      : reportSyncFailures(runtime, failures, "MCP sync", ["command", "commands"], "MCP");

  options.apply(failures);

  if (failures.length > 0) {
    return report();
  }

  if (previous === undefined && available.length === 0) {
    writeLine(runtime.stdout, `No managed ${kind} lock found; skipping ownership initialization`);

    return 0;
  }

  if (previous === undefined) {
    const items = kind === "plugins" ? "plugins" : "MCPs";
    writeLine(
      runtime.stdout,
      `Initializing managed ${kind} lock without removing existing ${items}`,
    );
  }

  const deferred = plan.removals.length ? options.remove(plan.removals, failures) : [];

  if (failures.length > 0) {
    return report();
  }

  options.commit(mergeLockEntries(order, plan.nextLock(deferred), retained, keyOf));
  writeLine(runtime.stdout, "Done.");

  return 0;
}
