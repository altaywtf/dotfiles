import { Schema } from "effect";
import { ADAPTERS } from "./adapters/registry.ts";
import { decodeOr, decodeOrThrow } from "./decode.ts";
import {
  type Harness,
  HARNESSES,
  McpLockedHarnesses,
  runHarness,
  SafeName,
  type Session,
} from "./harness.ts";
import type { Mcp, readLayeredMcps } from "./mcps/catalog.ts";
import { type Category, type Ledger, syncOwned } from "./ownership.ts";
import type { Presence } from "./recovery.ts";
import { writeLine } from "./runtime.ts";

const LockedMcpIdentity = Schema.Struct({ name: SafeName });

const LockedMcp = Schema.Struct({ name: SafeName, harnesses: McpLockedHarnesses });

type LockedMcp = typeof LockedMcp.Type;

const category: Category<Harness, LockedMcp> = {
  kind: "mcps",
  noun: "MCP",
  order: HARNESSES,
  keyOf: (mcp) => mcp.name,
  decode(value, label) {
    const { name } = decodeOr(
      LockedMcpIdentity,
      value,
      `${label}: every entry must have a safe name`,
    );

    return decodeOrThrow(LockedMcp, value, (detail) => `${label}: ${name} ${detail}`);
  },
  uninstall: ({ mcps }, { name }) => mcps.remove(name),
};

function presence(result: { status: number; stderr: string }, name: string): Presence {
  if (result.status === 0) {
    return "present";
  }

  const message = result.stderr.trim();

  return result.status === 1 &&
    (message.startsWith(`No MCP server named "${name}".`) ||
      message === `Error: No MCP server named '${name}' found.`)
    ? "absent"
    : "unknown";
}

function addMcps(
  { runtime, available }: Session,
  harness: Harness,
  mcps: ReadonlyArray<Mcp>,
  { failures, begin }: Ledger<LockedMcp>,
): void {
  const { label, cli } = ADAPTERS[harness];
  const { binary, mcps: commands } = cli;

  if (!available.includes(harness)) {
    writeLine(runtime.stdout, `Skipping ${label} MCPs: '${binary}' is not installed`);

    return;
  }

  if (mcps.length === 0) {
    writeLine(runtime.stdout, `No ${label} MCPs are selected for this profile`);

    return;
  }

  for (const mcp of mcps) {
    const { name } = mcp;

    const get = () =>
      runtime.run(binary, ["mcp", "get", name], { stdout: "capture", stderr: "capture" });

    const matches = (result: { status: number; stdout: string }) =>
      result.status === 0 && commands.matches(runtime.env, mcp, result.stdout);

    const existing = get();

    if (matches(existing)) {
      writeLine(runtime.stdout, `${label}: ${name} is already configured`);
      continue;
    }

    if (
      existing.status === 0 &&
      !commands.addOverwrites &&
      !runHarness(runtime, label, binary, commands.remove(name), failures)
    ) {
      continue;
    }

    const confirm = begin({ name, harnesses: [harness] }, () => presence(existing, name));
    const addFailures: typeof failures = [];

    if (runHarness(runtime, label, binary, commands.add(runtime.env, mcp), addFailures)) {
      confirm?.();
    } else if (commands.login && matches(get())) {
      confirm?.();
      writeLine(
        runtime.stdout,
        `${label}: ${name} is configured, but its login did not finish; run '${commands.login(name)}' if the mcp needs one`,
      );
    } else {
      failures.push(...addFailures);
    }
  }
}

export function syncMcps(
  session: Session,
  { mcps, localNames }: ReturnType<typeof readLayeredMcps>,
): number {
  const entries = mcps.map(({ name, harnesses }) => ({ name, harnesses }));

  return syncOwned(session, category, { entries, localNames }, (ledger) => {
    for (const harness of HARNESSES) {
      addMcps(
        session,
        harness,
        mcps.filter((mcp) => mcp.harnesses.includes(harness)),
        ledger,
      );
    }
  });
}
