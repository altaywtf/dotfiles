#!/usr/bin/env node

import { accessSync, constants, statSync } from "node:fs";
import { resolve } from "node:path";
import { stripVTControlCharacters } from "node:util";
import { Array, Effect, Option, Result, Schema } from "effect";

import { runMain } from "../lib/program.ts";
import { openCodeAvailable, syncOpenCode } from "./opencode.ts";
import { readLayeredPlugins } from "./plugins.ts";
import { readProfileModel, requireProfile } from "../profiles/model.ts";
import { HARNESS_INFO, HARNESSES, parseSyncArgs } from "./harness.ts";
import type { Harness } from "./harness.ts";
import { expandHeadersHelper, readLayeredMcps } from "./mcps/catalog.ts";
import type { Mcp } from "./mcps/catalog.ts";
import { claudeAuthMatches } from "./mcps/claude-config.ts";
import { createRuntime, resolveProfileName, writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";
import { errorMessage } from "../lib/diagnostics.ts";

const USAGE = `Usage: ./agents/doctor.ts [--profile PROFILE]

Reports the MCP authentication state of every managed MCP in each installed
harness, including headers helpers, and the command that repairs it. Exits 1
when an MCP needs a login or a working headers helper.`;

const CodexMcpList = Schema.fromJsonString(Schema.Unknown);

const CodexMcpEntry = Schema.Struct({
  name: Schema.String,
  auth_status: Schema.optionalKey(Schema.Unknown),
});

type Status = "ok" | "needs_login" | "unknown" | "failed";

type Finding = {
  harness: Harness;
  mcp: string;
  status: Status;
  detail: string;
  repair?: string;
};

function capture(runtime: Runtime, command: string, args: ReadonlyArray<string>) {
  const result = runtime.run(command, args, { stdout: "capture", stderr: "capture" });

  return { ...result, text: stripVTControlCharacters(`${result.stdout}\n${result.stderr}`) };
}

function helperProblem(path: string): string | undefined {
  const info = statSync(path, { throwIfNoEntry: false });

  if (!info) {
    return "is missing";
  }

  if (!info.isFile()) {
    return "is not a regular file";
  }

  try {
    accessSync(path, constants.X_OK);
  } catch {
    return "is not executable";
  }

  return undefined;
}

function helperFinding(runtime: Runtime, mcp: Mcp, helper: string): Finding | undefined {
  const problem = helperProblem(helper);

  if (problem !== undefined) {
    return {
      harness: "claude",
      mcp: mcp.name,
      status: "failed",
      detail: `headers helper ${helper} ${problem}`,
      repair: `create an executable ${helper} that prints the headers as JSON`,
    };
  }

  if (!claudeAuthMatches(runtime.env, mcp.name, helper, mcp.oauth)) {
    return {
      harness: "claude",
      mcp: mcp.name,
      status: "failed",
      detail: "headers helper is not configured",
      repair: "mise run agents:sync",
    };
  }

  return undefined;
}

function claudeFinding(runtime: Runtime, mcp: Mcp): Finding {
  const helper =
    mcp.headersHelper === undefined
      ? undefined
      : expandHeadersHelper(mcp.headersHelper, runtime.env.HOME);

  const helperFailure = helper === undefined ? undefined : helperFinding(runtime, mcp, helper);

  if (helperFailure !== undefined) {
    return helperFailure;
  }

  const result = capture(runtime, "claude", ["mcp", "get", mcp.name]);

  const statusLine =
    result.text
      .split("\n")
      .find((line) => line.trim().startsWith("Status:"))
      ?.trim() ?? "";

  const repair =
    helper === undefined ? `claude mcp login ${mcp.name}` : `check the headers ${helper} prints`;

  if (result.status !== 0) {
    return {
      harness: "claude",
      mcp: mcp.name,
      status: "failed",
      detail: result.text.trim().split("\n").at(-1) ?? "mcp get failed",
      repair: "mise run agents:sync",
    };
  }

  if (statusLine.includes("Connected")) {
    return {
      harness: "claude",
      mcp: mcp.name,
      status: "ok",
      detail: helper === undefined ? "connected" : "connected via headers helper",
    };
  }

  if (/auth/i.test(statusLine)) {
    return {
      harness: "claude",
      mcp: mcp.name,
      status: "needs_login",
      detail: statusLine.replace("Status:", "").trim(),
      repair,
    };
  }

  return {
    harness: "claude",
    mcp: mcp.name,
    status: "unknown",
    detail: statusLine || "no status reported",
    repair,
  };
}

function codexFinding(runtime: Runtime, mcp: Mcp): Finding {
  const result = capture(runtime, "codex", ["mcp", "list", "--json"]);
  const repair = `codex mcp login ${mcp.name}`;

  if (result.status !== 0) {
    return {
      harness: "codex",
      mcp: mcp.name,
      status: "failed",
      detail: result.text.trim().split("\n").at(-1) ?? "mcp list failed",
      repair: "mise run agents:sync",
    };
  }

  const entries = Schema.decodeResult(CodexMcpList)(result.stdout);

  if (Result.isFailure(entries)) {
    return {
      harness: "codex",
      mcp: mcp.name,
      status: "failed",
      detail: `unparseable mcp list: ${entries.failure.message}`,
      repair,
    };
  }

  const entry = Schema.decodeUnknownOption(Schema.Array(Schema.Unknown))(entries.success).pipe(
    Option.flatMap((items) =>
      Array.findFirst(items, (item) =>
        Schema.decodeUnknownOption(CodexMcpEntry)(item).pipe(
          Option.filter(({ name }) => name === mcp.name),
        ),
      ),
    ),
    Option.getOrUndefined,
  );

  if (entry === undefined) {
    return {
      harness: "codex",
      mcp: mcp.name,
      status: "failed",
      detail: "not configured",
      repair: "mise run agents:sync",
    };
  }

  const auth = Option.getOrElse(
    Schema.decodeUnknownOption(Schema.String)(entry.auth_status),
    () => "unknown",
  );

  return {
    harness: "codex",
    mcp: mcp.name,
    status: "unknown",
    detail: `${auth}; session validity is only reported at startup`,
    repair,
  };
}

function collect(runtime: Runtime, mcps: ReadonlyArray<Mcp>): Array<Finding> {
  const findings: Array<Finding> = [];
  const selected = (harness: Harness) => mcps.filter((mcp) => mcp.harnesses.includes(harness));

  for (const harness of HARNESSES) {
    const { binary, label } = HARNESS_INFO[harness];

    if (!runtime.commandExists(binary)) {
      writeLine(runtime.stdout, `Skipping ${label}: '${binary}' is not installed`);
      continue;
    }

    const chosen = selected(harness);

    if (chosen.length === 0) {
      continue;
    }

    switch (harness) {
      case "claude":
        findings.push(...chosen.map((mcp) => claudeFinding(runtime, mcp)));
        break;
      case "codex":
        findings.push(...chosen.map((mcp) => codexFinding(runtime, mcp)));
        break;
    }
  }

  return findings;
}

const MARK: Record<Status, string> = {
  ok: "ok",
  needs_login: "LOGIN",
  unknown: "?",
  failed: "FAIL",
};

function report(runtime: Runtime, findings: ReadonlyArray<Finding>): number {
  for (const finding of findings) {
    const label = HARNESS_INFO[finding.harness].label;
    writeLine(
      runtime.stdout,
      `${MARK[finding.status].padEnd(5)} ${label}: ${finding.mcp} - ${finding.detail}`,
    );

    if (
      (finding.status === "needs_login" || finding.status === "failed") &&
      finding.repair !== undefined
    ) {
      writeLine(runtime.stdout, `      repair: ${finding.repair}`);
    }
  }

  const broken = findings.filter(
    (finding) => finding.status === "needs_login" || finding.status === "failed",
  );

  writeLine(
    runtime.stdout,
    broken.length === 0
      ? "All managed MCPs are usable."
      : `${broken.length} MCP state(s) need attention.`,
  );

  return broken.length === 0 ? 0 : 1;
}

function run(runtime: Runtime, profileOverride: string | undefined): number {
  const scriptDir = import.meta.dirname;
  const repoDir = runtime.repoDir ?? resolve(scriptDir, "..");
  const profileName = resolveProfileName(runtime, scriptDir, profileOverride);
  const model = readProfileModel(resolve(repoDir, "chezmoi/.chezmoidata/profiles.json"));
  const profile = requireProfile(model, profileName);
  const { mcps } = readLayeredMcps(repoDir, profileName, profile.agentLayers);
  writeLine(runtime.stdout, `Profile: ${profileName}`);

  if (openCodeAvailable(runtime)) {
    const { plugins } = readLayeredPlugins(repoDir, profileName, profile.agentLayers);
    syncOpenCode(runtime, profileName, plugins, true);
    writeLine(runtime.stdout, "OpenCode: check live connections in /mcps");
  }

  return report(runtime, collect(runtime, mcps));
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
    return run(runtime, parsed.profile);
  } catch (error) {
    writeLine(runtime.stderr, `MCP doctor failed: ${errorMessage(error)}`);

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
