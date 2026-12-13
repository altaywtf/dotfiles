#!/usr/bin/env node

import { resolve } from "node:path";
import { Effect } from "effect";
import { runMain } from "../lib/program.ts";
import { readProfileModel, requireProfile } from "../profiles/model.ts";
import { GROK_BUILD_LABEL } from "./grok-build.ts";
import { HARNESS_INFO, parseSyncArgs } from "./harness.ts";
import { readLayeredMcps } from "./mcps/catalog.ts";
import { createRuntime, resolveProfileName, writeLine, type Runtime } from "./runtime.ts";
import { probeAgents, type Finding } from "./doctor-probes.ts";

const USAGE = `Usage: ./agents/doctor.ts [--profile PROFILE] [--json]

Check the local agent environment and managed MCP connections.
Exit 1 on failures or missing logins; unknown states are informational.`;

const MARK: Record<Finding["status"], string> = {
  ok: "ok",
  needs_login: "LOGIN",
  unknown: "?",
  failed: "FAIL",
};

const labels = {
  ...HARNESS_INFO,
  opencode: { label: "OpenCode" },
  "grok-build": { label: GROK_BUILD_LABEL },
};

function report(
  runtime: Runtime,
  profile: string,
  findings: Array<Finding>,
  json: boolean,
): number {
  const failed = findings.filter(
    (row) => row.status === "failed" || row.status === "needs_login",
  ).length;

  const unverified = findings.filter((row) => row.status === "unknown").length;

  if (json) {
    writeLine(runtime.stdout, JSON.stringify({ profile, findings, failed, unverified }));
  } else {
    writeLine(runtime.stdout, `Profile: ${profile}`);

    for (const finding of findings) {
      const label = labels[finding.harness].label;

      writeLine(
        runtime.stdout,
        `${MARK[finding.status].padEnd(5)} ${label}: ${finding.check} - ${finding.detail}`,
      );

      if ((finding.status === "needs_login" || finding.status === "failed") && finding.repair) {
        writeLine(runtime.stdout, `      repair: ${finding.repair}`);
      }
    }

    writeLine(runtime.stdout, `${failed} need attention; ${unverified} unverified.`);
  }

  return failed === 0 ? 0 : 1;
}

function run(runtime: Runtime, profileOverride: string | undefined, json: boolean): number {
  const scriptDir = import.meta.dirname;
  const repoDir = runtime.repoDir ?? resolve(scriptDir, "..");
  const profileName = resolveProfileName(runtime, scriptDir, profileOverride);
  const model = readProfileModel(resolve(repoDir, "chezmoi/.chezmoidata/profiles.json"));
  const profile = requireProfile(model, profileName);
  const { mcps } = readLayeredMcps(repoDir, profileName, profile.agentLayers, runtime.env.HOME);

  const findings = probeAgents(runtime, profileName, repoDir, profile.agentLayers, mcps);

  return report(runtime, profileName, findings, json);
}

export function main(args: ReadonlyArray<string>, runtime: Runtime = createRuntime()): number {
  const json = args.includes("--json");

  const parsed = parseSyncArgs(
    args.filter((arg) => arg !== "--json"),
    USAGE,
    false,
  );

  if (parsed.kind === "help") {
    writeLine(runtime.stdout, USAGE);

    return 0;
  }

  if (parsed.kind === "error") {
    writeLine(runtime.stderr, parsed.message);

    return 2;
  }

  try {
    return run(runtime, parsed.profile, json);
  } catch {
    if (json) {
      writeLine(
        runtime.stdout,
        JSON.stringify({ error: "Cannot load agent configuration", failed: 1 }),
      );
    } else {
      writeLine(
        runtime.stderr,
        "Cannot load agent configuration. Check the active profile and manifests.",
      );
    }

    return 1;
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
