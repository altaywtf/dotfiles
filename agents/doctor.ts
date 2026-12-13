#!/usr/bin/env node

import { accessSync, constants, statSync } from "node:fs";
import { resolve } from "node:path";
import { stripVTControlCharacters } from "node:util";
import { Array, Effect, Option, Result, Schema } from "effect";

import { runMain } from "../lib/program.ts";
import { GROK_BUILD_LABEL, grokBuildAvailable, grokPluginStatus } from "./grok-build.ts";
import { openCodeCommand, staleSkills, syncOpenCode } from "./opencode.ts";
import { readLayeredPlugins } from "./plugins.ts";
import { type AgentLayer, readProfileModel, requireProfile } from "../profiles/model.ts";
import { HARNESS_INFO, HARNESSES, parseSyncArgs } from "./harness.ts";
import type { Harness } from "./harness.ts";
import { expandHeadersHelper, readLayeredMcps } from "./mcps/catalog.ts";
import type { Mcp } from "./mcps/catalog.ts";
import { claudeAuthMatches } from "./mcps/claude-config.ts";
import { createRuntime, resolveProfileName, writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";

const USAGE = `Usage: ./agents/doctor.ts [--profile PROFILE] [--json]

Check the local agent environment and managed MCP connections.
Exit 1 on failures or missing logins; unknown states are informational.`;

const CodexMcpList = Schema.fromJsonString(Schema.Unknown);

const CodexMcpEntry = Schema.Struct({
  name: Schema.String,
  auth_status: Schema.optionalKey(Schema.Unknown),
  transport: Schema.optionalKey(Schema.Unknown),
  enabled: Schema.optionalKey(Schema.Unknown),
});

type Status = "ok" | "needs_login" | "unknown" | "failed";

type Finding = {
  harness: Harness | "opencode" | "grok-build";
  check: string;
  status: Status;
  detail: string;
  repair?: string;
};

function capture(runtime: Runtime, command: string, args: ReadonlyArray<string>) {
  const result = runtime.run(command, args, {
    cwd: runtime.env.HOME,
    timeout: 10_000,
    stdout: "capture",
    stderr: "capture",
  });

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
      check: mcp.name,
      status: "failed",
      detail: `headers helper ${helper} ${problem}`,
      repair: `create an executable ${helper} that prints the headers as JSON`,
    };
  }

  if (!claudeAuthMatches(runtime.env, mcp.name, helper, mcp.oauth)) {
    return {
      harness: "claude",
      check: mcp.name,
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
      check: mcp.name,
      status: "failed",
      detail: "MCP probe failed",
      repair: "mise run agents:sync",
    };
  }

  if (statusLine.includes("Connected")) {
    return {
      harness: "claude",
      check: mcp.name,
      status: "ok",
      detail: helper === undefined ? "connected" : "connected via headers helper",
    };
  }

  if (/auth/i.test(statusLine)) {
    return {
      harness: "claude",
      check: mcp.name,
      status: "needs_login",
      detail: "authentication required",
      repair,
    };
  }

  return {
    harness: "claude",
    check: mcp.name,
    status: "unknown",
    detail: "no recognized status",
    repair,
  };
}

const PaperReply = Schema.fromJsonString(
  Schema.Struct({
    jsonrpc: Schema.Literal("2.0"),
    id: Schema.Literal(1),
    result: Schema.Struct({
      serverInfo: Schema.Struct({ name: Schema.Literal("paper-desktop") }),
      capabilities: Schema.Struct({ tools: Schema.Struct({}) }),
    }),
  }),
);

function paperFinding(
  runtime: Runtime,
  entry: unknown,
  command: readonly [string, ...Array<string>],
): Finding {
  const row = { harness: "codex", check: "paper" } as const;

  const server = Schema.Struct({
    enabled: Schema.Literal(true),
    transport: Schema.Struct({
      type: Schema.Literal("stdio"),
      command: Schema.Literal(command[0]),
      args: Schema.Tuple([Schema.Literal("mcp")]),
    }),
  });

  if (!Schema.is(server)(entry)) {
    return {
      ...row,
      status: "failed",
      detail: "managed Paper relay missing or disabled",
      repair: "mise run agents:sync",
    };
  }

  const request = {
    jsonrpc: "2.0",
    id: 1,
    method: "initialize",
    params: {
      protocolVersion: "2025-03-26",
      capabilities: {},
      clientInfo: { name: "doctor", version: "1" },
    },
  };

  const result = runtime.run(command[0], command.slice(1), {
    input: `${JSON.stringify(request)}\n`,
    cwd: runtime.env.HOME,
    timeout: 10_000,
    stdout: "capture",
    stderr: "ignore",
  });

  if (result.status !== 0 || Option.isNone(Schema.decodeOption(PaperReply)(result.stdout))) {
    return {
      ...row,
      status: "failed",
      detail: "Paper relay did not initialize",
      repair: "open Paper Desktop and retry",
    };
  }

  return { ...row, status: "ok", detail: "Paper relay initialized" };
}

function codexFinding(runtime: Runtime, mcp: Mcp): Finding {
  const result = capture(runtime, "codex", ["mcp", "list", "--json"]);
  const repair = `codex mcp login ${mcp.name}`;

  if (result.status !== 0) {
    return {
      harness: "codex",
      check: mcp.name,
      status: "failed",
      detail: "MCP probe failed",
      repair: "mise run agents:sync",
    };
  }

  const entries = Schema.decodeResult(CodexMcpList)(result.stdout);

  if (Result.isFailure(entries)) {
    return {
      harness: "codex",
      check: mcp.name,
      status: "failed",
      detail: "unparseable MCP list",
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
      check: mcp.name,
      status: "failed",
      detail: "not configured",
      repair: "mise run agents:sync",
    };
  }

  if (mcp.name === "paper" && "command" in mcp) {
    return paperFinding(runtime, entry, mcp.command);
  }

  const auth = Option.getOrElse(
    Schema.decodeUnknownOption(
      Schema.Literals(["o_auth", "oauth", "bearer_token", "unsupported", "not_logged_in"]),
    )(entry.auth_status),
    () => "unknown",
  );

  return {
    harness: "codex",
    check: mcp.name,
    status: "unknown",
    detail: `${auth}; session validity is only reported at startup`,
  };
}

const ClaudeLogin = Schema.fromJsonString(Schema.Struct({ loggedIn: Schema.Boolean }));

const Connections = Schema.fromJsonString(
  Schema.Array(Schema.Struct({ id: Schema.String, connections: Schema.Array(Schema.Unknown) })),
);

const Models = Schema.fromJsonString(
  Schema.Struct({
    data: Schema.Array(
      Schema.Struct({
        providerID: Schema.String,
        enabled: Schema.Boolean,
        status: Schema.String,
        type: Schema.optionalKey(Schema.String),
      }),
    ),
  }),
);

function loginFinding(runtime: Runtime, harness: Harness): Finding {
  const row = { harness, check: "login" };

  const result = capture(
    runtime,
    harness,
    harness === "claude" ? ["auth", "status", "--json"] : ["login", "status"],
  );

  const loggedIn =
    harness === "claude"
      ? Option.getOrUndefined(Schema.decodeOption(ClaudeLogin)(result.stdout))?.loggedIn
      : /^Logged in\b/m.test(result.text)
        ? true
        : /^Not logged in\b/m.test(result.text)
          ? false
          : undefined;

  if (loggedIn === false) {
    return {
      ...row,
      status: "needs_login",
      detail: "signed out",
      repair: harness === "claude" ? "claude auth login" : "codex login",
    };
  }

  if (result.status !== 0 || loggedIn === undefined) {
    return {
      ...row,
      status: "failed",
      detail: "login status unavailable",
      repair: harness === "claude" ? "claude auth status" : "codex login status",
    };
  }

  return { ...row, status: "ok", detail: "signed in" };
}

function providerFindings(
  probe: (args: Array<string>) => { status: number; stdout: string },
): Array<Finding> {
  const rows: Array<Finding> = [];
  const models = probe(["api", "get", "/api/model"]);
  const catalog = Schema.decodeOption(Models)(models.stdout);

  if (models.status !== 0 || Option.isNone(catalog)) {
    return [
      {
        harness: "opencode",
        check: "models",
        status: "failed",
        detail: "catalog unavailable",
        repair: "Open /models",
      },
    ];
  }

  const enabled = catalog.value.data.filter(
    (model) =>
      model.enabled &&
      model.status !== "deprecated" &&
      (model.type === undefined || model.type === "chat"),
  );

  const providers = new Set(enabled.map((model) => model.providerID));

  if (!providers.size) {
    rows.push({
      harness: "opencode",
      check: "models",
      status: "failed",
      detail: "no enabled chat models",
      repair: "Open /connect, then /models",
    });
  } else {
    rows.push({
      harness: "opencode",
      check: "models",
      status: "ok",
      detail: `${enabled.length} enabled chat models across ${providers.size} providers`,
    });
  }

  const auth = probe(["auth", "list", "--format", "json"]);
  const connections = Schema.decodeOption(Connections)(auth.stdout);

  if (auth.status !== 0 || Option.isNone(connections)) {
    rows.push({
      harness: "opencode",
      check: "credentials",
      status: "failed",
      detail: "cannot read integration status",
      repair: "Open /connect",
    });

    return rows;
  }

  const count = connections.value.filter(
    (entry) => providers.has(entry.id) && entry.connections.length > 0,
  ).length;

  rows.push({
    harness: "opencode",
    check: "credentials",
    status: count ? "ok" : "unknown",
    detail: count
      ? `Stored connections for ${count} matching providers`
      : "No matching stored connection; external authentication possible",
  });

  return rows;
}

function collect(runtime: Runtime, mcps: ReadonlyArray<Mcp>): Array<Finding> {
  const findings: Array<Finding> = [];
  const selected = (harness: Harness) => mcps.filter((mcp) => mcp.harnesses.includes(harness));

  for (const harness of HARNESSES) {
    const { binary, label } = HARNESS_INFO[harness];

    if (!runtime.commandExists(binary)) {
      findings.push({
        harness,
        check: "installation",
        status: "unknown",
        detail: `Skipping ${label}: '${binary}' is not installed`,
      });
      continue;
    }

    findings.push({ harness, check: "installation", status: "ok", detail: "installed" });
    findings.push(loginFinding(runtime, harness));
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

const McpResponse = Schema.fromJsonString(
  Schema.Struct({
    data: Schema.Array(
      Schema.Struct({ name: Schema.String, status: Schema.Struct({ status: Schema.String }) }),
    ),
  }),
);

const BrowserResponse = Schema.fromJsonString(Schema.Struct({ connected: Schema.Boolean }));

function grokFindings(
  runtime: Runtime,
  profile: string,
  repoDir: string,
  layers: ReadonlyArray<AgentLayer>,
): Array<Finding> {
  if (!grokBuildAvailable(runtime)) {
    return [];
  }

  const { plugins } = readLayeredPlugins(repoDir, profile, layers);

  return plugins
    .filter((p) => p.harnesses.includes("grok-build"))
    .map((plugin): Finding => {
      const row = { harness: "grok-build" as const, check: plugin.name };
      const result = Result.try(() => grokPluginStatus(runtime, plugin));
      const state = Result.isSuccess(result) ? result.success : "unknown";

      switch (state) {
        case "current":
          return { ...row, status: "ok", detail: "installed guidance matches checkout" };
        case "mixed":
          return {
            ...row,
            status: "unknown",
            detail: "mixed cache versions; check active marketplace",
          };
        case "unknown":
          return { ...row, status: "unknown", detail: "cannot compare installed guidance" };
        case "missing":
        case "stale":
          return {
            ...row,
            status: "failed",
            detail:
              state === "missing" ? "not installed" : "no installed guidance matches checkout",
            repair:
              "Update the marketplace or run mise run agents:update for local plugins, then reload the window",
          };
      }
    });
}

function openCodeFindings(
  runtime: Runtime,
  profile: string,
  repoDir: string,
  layers: ReadonlyArray<AgentLayer>,
): Array<Finding> {
  const home = runtime.env.HOME;
  const cli = openCodeCommand(runtime);

  if (!cli) {
    if (!layers.includes("devbox") && !layers.includes("workstation")) {
      return [];
    }

    return [
      {
        harness: "opencode",
        check: "installation",
        status: "failed",
        detail: "missing",
        repair: layers.includes("devbox") ? "Install the OpenCode CLI" : "Install OpenCode Rune",
      },
    ];
  }

  const rows: Array<Finding> = [];

  function add(check: string, status: Status, detail: string, repair?: string) {
    rows.push({ harness: "opencode", check, status, detail, repair });
  }

  add("installation", "ok", cli === "opencode" ? "CLI" : "Rune");

  const probe = (cmd: string, args: Array<string>) =>
    runtime.run(cmd, args, {
      stdout: "capture",
      stderr: "capture",
      timeout: 10_000,
      cwd: home,
    });

  let managed: Array<string> = [];
  let skillDirs: Array<string> = [];

  try {
    const { plugins } = readLayeredPlugins(repoDir, profile, layers);
    const settings = syncOpenCode(runtime, profile, plugins, true);
    managed = Object.keys(settings.mcp.servers);
    skillDirs = settings.skills;
    add("configuration", "ok", `synchronized; compaction buffer ${settings.compaction.buffer}`);
  } catch {
    add(
      "configuration",
      "failed",
      "cannot verify generated files",
      "Check local edits and run mise run agents:sync",
    );
  }

  if (home && profile === "personal-workstation" && managed.includes("browse")) {
    const result = probe(resolve(home, ".local/bin/browse"), ["status", "--json"]);
    const parsed = Schema.decodeOption(BrowserResponse)(result.stdout);

    if (result.status !== 0 || Option.isNone(parsed)) {
      add("browser", "failed", "status unavailable", "browse status");
    } else if (parsed.value.connected) {
      add("browser", "ok", "connected");
    } else {
      add("browser", "failed", "disconnected", "browse status");
    }
  }

  const service = probe(cli, ["service", "status"]);

  if (service.status !== 0 || !URL.canParse(service.stdout.trim())) {
    add(
      "server",
      "failed",
      "service unavailable",
      cli === "opencode" ? "opencode service start" : "Open Rune",
    );

    return rows;
  }

  if (skillDirs.length > 0) {
    const catalog = probe(cli, ["api", "get", "/api/skill"]);
    const diff = Result.try(() => staleSkills(skillDirs, catalog.stdout));

    if (catalog.status !== 0 || Result.isFailure(diff)) {
      add("skills", "unknown", "cannot compare the running catalog");
    } else if (diff.success > 0) {
      add(
        "skills",
        "failed",
        `${diff.success} skill entries differ from disk`,
        "Run /reload in OpenCode, then recheck the catalog",
      );
    } else {
      add("skills", "ok", "running catalog matches checkout");
    }
  }

  rows.push(...providerFindings((args) => probe(cli, args)));
  const result = probe(cli, ["api", "get", "/api/mcp"]);
  const parsed = Schema.decodeOption(McpResponse)(result.stdout);

  if (result.status !== 0 || Option.isNone(parsed)) {
    add(
      "server",
      "failed",
      "MCP status unavailable",
      cli === "opencode" ? "opencode service status" : "Check Rune server status",
    );

    return rows;
  }

  add("server", "ok", "reachable");

  for (const name of managed) {
    const state = parsed.value.data.find((entry) => entry.name === name)?.status.status;

    switch (state) {
      case "connected":
        add(name, "ok", "connected");
        break;
      case "needs_auth":
        add(name, "needs_login", "authentication required", `Open /mcps and sign in to ${name}`);
        break;
      case "pending":
        add(name, "unknown", "pending");
        break;
      default:
        add(
          name,
          "failed",
          state === "disabled" ? "disabled" : state === undefined ? "missing" : "connection failed",
          `Check ${name} in /mcps`,
        );
    }
  }

  return rows;
}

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

  return report(
    runtime,
    profileName,
    [
      ...openCodeFindings(runtime, profileName, repoDir, profile.agentLayers),
      ...grokFindings(runtime, profileName, repoDir, profile.agentLayers),
      ...collect(runtime, mcps),
    ],
    json,
  );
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
