#!/usr/bin/env node

import { errorMessage, sanitizeDiagnostic } from "../lib/diagnostics.ts";

import { resolve } from "node:path";
import { Effect, Schema } from "effect";

import { runMain, toCliFailure } from "../lib/program.ts";
import { readProfileModel, requireProfile } from "../profiles/model.ts";
import { decodeOr, decodeOrThrow } from "./decode.ts";
import {
  HARNESS_INFO,
  PluginLockedHarnesses as LockedHarnesses,
  parseSyncArgs,
  SafeName,
} from "./harness.ts";
import type { SyncFailure } from "./harness.ts";
import {
  MCP_HARNESSES as HARNESSES,
  expandHeadersHelper,
  readLayeredMcps,
} from "./mcps/catalog.ts";
import type { Mcp, McpHarness as Harness } from "./mcps/catalog.ts";
import { claudeAuthMatches } from "./mcps/claude-config.ts";
import { codexCallbackUrl, codexOAuthMatches } from "./mcps/codex-config.ts";
import { reconcile, mergeLockEntries } from "./ownership.ts";
import { installs, type Presence } from "./recovery.ts";
import {
  managedLockLocation,
  withManagedLock,
  readLockFile,
  readOverlayOwnership,
  writeLockFile,
} from "./lock.ts";
import type { OverlayOwnership } from "./lock.ts";
import { createRuntime, resolveProfileName, writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";

type McpFailure = SyncFailure;

const clients = {
  ...HARNESS_INFO,
  antigravity: { binary: "agy", label: "Antigravity" },
};

const LockedMcpIdentity = Schema.Struct({ name: SafeName });

const LockedMcp = Schema.Struct({ name: SafeName, harnesses: LockedHarnesses });

type LockedMcp = Pick<Mcp, "name" | "harnesses">;

const McpLockDocument = Schema.Struct({
  version: Schema.Literal(1),
  mcps: Schema.Array(Schema.Json),
});

type McpLock = {
  version: 1;
  mcps: Array<LockedMcp>;
  overlays?: OverlayOwnership;
};

function readMcpLock(lockPath: string): Array<LockedMcp> | undefined {
  const parsed = readLockFile(lockPath, "MCP");

  if (parsed === undefined) {
    return undefined;
  }

  const label = `Invalid managed MCP lock at ${lockPath}`;
  const invalidLockMessage = `${label}: expected version 1 and an mcps array`;
  const lock = decodeOr(McpLockDocument, parsed, invalidLockMessage);

  const mcps = lock.mcps.map((mcp, index) => {
    const { name } = decodeOr(
      LockedMcpIdentity,
      mcp,
      `${label}: mcps[${index}] must have a safe name`,
    );

    return decodeOrThrow(LockedMcp, mcp, (detail) => `${label}: ${name} ${detail}`);
  });

  const names = mcps.map((mcp) => mcp.name);

  if (new Set(names).size !== names.length) {
    throw new Error(`${label}: MCP names must be unique`);
  }

  return mcps.flatMap(({ name, harnesses }) => {
    const active = harnesses.filter((harness) => harness !== "opencode");

    return active.length ? [{ name, harnesses: active }] : [];
  });
}

function writeMcpLock(
  lockPath: string,
  mcps: ReadonlyArray<LockedMcp>,
  overlays?: OverlayOwnership,
): void {
  const lock: McpLock = { version: 1, mcps: [...mcps], overlays };
  writeLockFile(lockPath, lock);
}

function mcpRemoveArgs(harness: Harness, name: string): Array<string> {
  switch (harness) {
    case "claude":
      return ["mcp", "remove", "-s", "user", name];
    case "antigravity":
    case "codex":
      return ["mcp", "remove", name];
  }
}

function runPlanned(
  runtime: Runtime,
  label: string,
  binary: string,
  args: ReadonlyArray<string>,
  failures: Array<McpFailure>,
): boolean {
  writeLine(runtime.stdout, `${label}: ${binary} ${args.join(" ")}`);
  const result = runtime.run(binary, args, { stdout: "capture", stderr: "capture" });

  if (result.status !== 0) {
    failures.push({
      diagnostic: sanitizeDiagnostic(`${result.stdout}\n${result.stderr}`),
      summary: `${label}: ${args.join(" ")} (exit ${result.status})`,
    });

    return false;
  }

  return true;
}

function matchesTransport(output: string, mcp: Mcp, harness: "codex" | "claude"): boolean {
  if (!("command" in mcp)) {
    return output.includes(`${harness === "codex" ? "url" : "URL"}: ${mcp.url}\n`);
  }

  const [command, ...args] = mcp.command;
  const lines = new Set(output.split("\n").map((line) => line.trim()));

  return (
    lines.has(`${harness === "codex" ? "command" : "Command"}: ${command}`) &&
    lines.has(`${harness === "codex" ? "args" : "Args"}: ${args.join(" ")}`)
  );
}

type McpInstalls = ReturnType<typeof installs<LockedMcp>>;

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

function applyCodex(
  runtime: Runtime,
  mcps: ReadonlyArray<Mcp>,
  failures: Array<McpFailure>,
  journal: McpInstalls,
): void {
  const label = "Codex";
  const selected = mcps.filter((mcp) => mcp.harnesses.includes("codex"));

  if (!runtime.commandExists("codex")) {
    writeLine(runtime.stdout, `Skipping ${label} MCPs: 'codex' is not installed`);

    return;
  }

  if (selected.length === 0) {
    writeLine(runtime.stdout, `No ${label} MCPs are selected for this profile`);

    return;
  }

  for (const mcp of selected) {
    const matches = (result: { status: number; stdout: string }) =>
      result.status === 0 &&
      matchesTransport(result.stdout, mcp, "codex") &&
      codexOAuthMatches(runtime.env, mcp.name, mcp.oauth);

    const existing = runtime.run("codex", ["mcp", "get", mcp.name], {
      stdout: "capture",
      stderr: "capture",
    });

    if (matches(existing)) {
      writeLine(runtime.stdout, `${label}: ${mcp.name} is already configured`);
      continue;
    }

    const addArgs = codexAddArgs(mcp);

    const confirm = journal.begin({ name: mcp.name, harnesses: ["codex"] }, () =>
      presence(existing, mcp.name),
    );

    writeLine(runtime.stdout, `${label}: codex ${addArgs.join(" ")}`);
    const added = runtime.run("codex", addArgs, { stdout: "capture", stderr: "capture" });

    if (added.status === 0) {
      confirm?.();
      continue;
    }

    const converged = runtime.run("codex", ["mcp", "get", mcp.name], {
      stdout: "capture",
      stderr: "capture",
    });

    if (matches(converged)) {
      confirm?.();
      writeLine(
        runtime.stdout,
        `${label}: ${mcp.name} is configured, but its login did not finish; run 'codex mcp login ${mcp.name}' if the mcp needs one`,
      );
      continue;
    }

    failures.push({
      diagnostic: sanitizeDiagnostic(`${added.stdout}\n${added.stderr}`),
      summary: `${label}: ${addArgs.join(" ")} (exit ${added.status})`,
    });
  }
}

function codexAddArgs(mcp: Mcp): Array<string> {
  if ("command" in mcp) {
    return ["mcp", "add", mcp.name, "--", ...mcp.command];
  }

  if (mcp.oauth === undefined) {
    return ["mcp", "add", mcp.name, "--url", mcp.url];
  }

  return [
    "mcp",
    "add",
    "-c",
    `mcp_oauth_callback_url=${JSON.stringify(codexCallbackUrl(mcp.oauth))}`,
    mcp.name,
    "--url",
    mcp.url,
    "--oauth-client-id",
    mcp.oauth.clientId,
  ];
}

function claudeAddArgs(mcp: Mcp, headersHelper: string | undefined): Array<string> {
  if ("command" in mcp) {
    return ["mcp", "add", "-s", "user", mcp.name, "--", ...mcp.command];
  }

  if (headersHelper === undefined && mcp.oauth === undefined) {
    return ["mcp", "add", "-t", "http", "-s", "user", mcp.name, mcp.url];
  }

  const config = JSON.stringify({
    type: "http",
    url: mcp.url,
    headersHelper,
    oauth: mcp.oauth,
  });

  return ["mcp", "add-json", "-s", "user", mcp.name, config];
}

function applyClaude(
  runtime: Runtime,
  mcps: ReadonlyArray<Mcp>,
  failures: Array<McpFailure>,
  journal: McpInstalls,
): void {
  const label = "Claude Code";
  const selected = mcps.filter((mcp) => mcp.harnesses.includes("claude"));

  if (!runtime.commandExists("claude")) {
    writeLine(runtime.stdout, `Skipping ${label} MCPs: 'claude' is not installed`);

    return;
  }

  if (selected.length === 0) {
    writeLine(runtime.stdout, `No ${label} MCPs are selected for this profile`);

    return;
  }

  for (const mcp of selected) {
    const headersHelper =
      mcp.headersHelper === undefined
        ? undefined
        : expandHeadersHelper(mcp.headersHelper, runtime.env.HOME);

    const existing = runtime.run("claude", ["mcp", "get", mcp.name], {
      stdout: "capture",
      stderr: "capture",
    });

    if (existing.status === 0) {
      if (
        matchesTransport(existing.stdout, mcp, "claude") &&
        claudeAuthMatches(runtime.env, mcp.name, headersHelper, mcp.oauth)
      ) {
        writeLine(runtime.stdout, `${label}: ${mcp.name} is already configured`);
        continue;
      }

      const removed = runPlanned(
        runtime,
        label,
        "claude",
        ["mcp", "remove", "-s", "user", mcp.name],
        failures,
      );

      if (!removed) {
        continue;
      }
    }

    const confirm = journal.begin({ name: mcp.name, harnesses: ["claude"] }, () =>
      presence(existing, mcp.name),
    );

    if (runPlanned(runtime, label, "claude", claudeAddArgs(mcp, headersHelper), failures)) {
      confirm?.();
    }
  }
}

function removeStaleMcps(
  runtime: Runtime,
  stale: ReadonlyArray<LockedMcp>,
  failures: Array<McpFailure>,
  journal: McpInstalls,
): Array<LockedMcp> {
  const leftover: Array<LockedMcp> = [];

  for (const mcp of stale) {
    const leftoverHarnesses: Array<Harness> = [];

    for (const harness of mcp.harnesses) {
      const { binary, label } = clients[harness];

      if (!runtime.commandExists(binary)) {
        leftoverHarnesses.push(harness);
        writeLine(runtime.stdout, `Skipping ${label} MCP removal: '${binary}' is not installed`);
        continue;
      }

      const args = mcpRemoveArgs(harness, mcp.name);
      writeLine(runtime.stdout, `Removing stale managed MCP: ${mcp.name} from ${label}`);
      const removed = runPlanned(runtime, label, binary, args, failures);

      if (!removed) {
        leftoverHarnesses.push(harness);
      } else {
        journal.removed({ name: mcp.name, harnesses: [harness] });
      }
    }

    if (leftoverHarnesses.length > 0) {
      leftover.push({ name: mcp.name, harnesses: leftoverHarnesses });
    }
  }

  return leftover;
}

type McpOptions = {
  profile?: string;
};

const USAGE = "Usage: ./agents/mcps.ts [--profile PROFILE]";

function apply(runtime: Runtime, options: McpOptions): number {
  const scriptDir = import.meta.dirname;
  const repoDir = runtime.repoDir ?? resolve(scriptDir, "..");
  const profileName = resolveProfileName(runtime, scriptDir, options.profile);

  const model = readProfileModel(resolve(repoDir, "profiles/profiles.json"));
  const profile = requireProfile(model, profileName);

  const { layers, mcps, localPath, localNames } = readLayeredMcps(
    repoDir,
    profileName,
    profile.agentLayers,
    runtime.env.HOME,
  );

  writeLine(runtime.stdout, `Profile: ${profileName}`);
  writeLine(runtime.stdout, `MCP layers: ${layers.join(", ")}`);

  if (localPath) {
    writeLine(runtime.stdout, `Local overlay: ${localPath}`);
  }

  const mcpLockPath = managedLockLocation(runtime.env, "mcps");
  const saved = readMcpLock(mcpLockPath);

  const journal = installs<LockedMcp>(
    runtime,
    mcpLockPath,
    (value) =>
      decodeOr(
        Schema.Struct({
          name: SafeName,
          harnesses: Schema.NonEmptyArray(Schema.Literals(HARNESSES)),
        }),
        value,
        "Invalid MCP recovery entry",
      ),
    (entry) => `${entry.name}:${entry.harnesses.join(",")}`,
    (entry) =>
      Boolean(
        saved?.some(
          (old) =>
            old.name === entry.name && entry.harnesses.every((h) => old.harnesses.includes(h)),
        ),
      ),
    {
      repoDir,
      names: localNames,
      name: (entry) => entry.name,
      previous: readOverlayOwnership(mcpLockPath),
    },
  );

  const previouslyManaged = journal.recovered.length
    ? mergeLockEntries(HARNESSES, saved ?? [], journal.recovered, (entry) => entry.name)
    : saved;

  const { overlay } = journal;

  const available = HARNESSES.filter((harness) => runtime.commandExists(clients[harness].binary));

  return reconcile<Harness, LockedMcp>(runtime, {
    kind: "MCP",
    order: HARNESSES,
    previous: previouslyManaged,
    selected: mcps.map(({ name, harnesses }) => ({ name, harnesses })),
    available,
    kept: overlay.kept,
    keyOf: (mcp) => mcp.name,
    apply(failures) {
      for (const harness of HARNESSES) {
        if (harness === "claude") {
          applyClaude(runtime, mcps, failures, journal);
        } else if (harness === "codex") {
          applyCodex(runtime, mcps, failures, journal);
        } else if (available.includes(harness)) {
          const { binary, label } = clients[harness];

          for (const mcp of mcps) {
            if (mcp.harnesses.includes(harness)) {
              const confirm = journal.begin({ name: mcp.name, harnesses: [harness] }, () => {
                const list = runtime.run(binary, ["mcp", "list"], {
                  stdout: "capture",
                  stderr: "capture",
                });

                const [header, ...rows] = list.stdout.trim().split("\n");

                if (list.status !== 0 || !header?.match(/^NAME\s+TYPE\s+STATUS\s+/)) {
                  return "unknown";
                }

                return rows.some((row) => row.trim().split(/\s+/)[0] === mcp.name)
                  ? "present"
                  : "absent";
              });

              if (
                runPlanned(
                  runtime,
                  label,
                  binary,
                  ["mcp", "add", mcp.name, ...("command" in mcp ? mcp.command : [mcp.url])],
                  failures,
                )
              ) {
                confirm?.();
              }
            }
          }
        }
      }
    },
    remove: (stale, failures) => removeStaleMcps(runtime, stale, failures, journal),
    commit(next) {
      writeMcpLock(mcpLockPath, next, overlay.next);
      journal.finish();
    },
  });
}

export function main(args: ReadonlyArray<string>, runtime: Runtime = createRuntime()): number {
  const parsed = parseSyncArgs(args, USAGE, false);

  if (parsed.kind === "help") {
    writeLine(runtime.stdout, USAGE);

    return 0;
  }

  if (parsed.kind === "error") {
    writeLine(runtime.stderr, parsed.message);

    return 2;
  }

  try {
    return withManagedLock(runtime.env, "mcps", parsed.profile, () =>
      apply(runtime, { profile: parsed.profile }),
    );
  } catch (error) {
    writeLine(runtime.stderr, `MCP sync failed: ${errorMessage(error)}`);

    return toCliFailure(error).exitCode;
  }
}

const entrypoint = process.argv[1];

if (entrypoint !== undefined && resolve(entrypoint) === import.meta.filename) {
  runMain(
    Effect.sync(() => {
      process.exitCode = main(process.argv.slice(2));
    }),
  );
}
