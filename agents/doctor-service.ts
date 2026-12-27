import { accessSync, constants } from "node:fs";
import { delimiter, isAbsolute, join } from "node:path";
import { Option, Schema } from "effect";
import type { Finding } from "./doctor-probes.ts";
import type { Runtime } from "./runtime.ts";

const ServiceInfo = Schema.fromJsonString(
  Schema.Struct({ version: Schema.String, pid: Schema.Int.check(Schema.isGreaterThan(0)) }),
);

const ClaudeLogin = Schema.fromJsonString(Schema.Struct({ loggedIn: Schema.Boolean }));

function capture(
  runtime: Runtime,
  command: string,
  args: ReadonlyArray<string>,
  env?: NodeJS.ProcessEnv,
) {
  return runtime.run(command, args, {
    cwd: runtime.env.HOME,
    timeout: 10_000,
    stdout: "capture",
    stderr: "capture",
    env,
  });
}

function installedVersion(runtime: Runtime, command: string): string | undefined {
  const result = capture(runtime, command, ["--version"]);

  return result.status === 0 ? /\d+\.\d+\.\d+\S*/.exec(result.stdout)?.[0] : undefined;
}

function processVariable(process: string, name: string): string | undefined {
  return new RegExp(`\\s${name}=(.*?)(?=\\s[A-Za-z_]\\w*=|\\s*$)`).exec(process)?.[1];
}

function serviceClaude(process: string): string | undefined {
  const override = processVariable(process, "OPENCODE_CLAUDE_PATH");

  if (override) {
    return override;
  }

  return processVariable(process, "PATH")
    ?.split(delimiter)
    .filter((directory) => isAbsolute(directory))
    .map((directory) => join(directory, "claude"))
    .find((path) => {
      try {
        accessSync(path, constants.X_OK);

        return true;
      } catch {
        return false;
      }
    });
}

function versionFinding(
  check: string,
  running: string | undefined,
  installed: string | undefined,
  repair: string,
): Finding {
  const row = { harness: "opencode", check } as const;

  if (running === undefined || installed === undefined) {
    return { ...row, status: "unknown", detail: "cannot compare versions" };
  }

  if (running !== installed) {
    return {
      ...row,
      status: "failed",
      detail: `service uses ${running}; ${installed} is installed`,
      repair,
    };
  }

  return { ...row, status: "ok", detail: `service uses ${running}` };
}

export function serviceVersionFindings(
  runtime: Runtime,
  cli: string,
  restart: string,
): Array<Finding> {
  const response = capture(runtime, cli, ["api", "get", "/api/info"]);
  const info = Option.getOrUndefined(Schema.decodeOption(ServiceInfo)(response.stdout));

  const rows = [versionFinding("version", info?.version, installedVersion(runtime, cli), restart)];

  if (!runtime.commandExists("claude")) {
    return rows;
  }

  const process =
    info && capture(runtime, "ps", ["eww", "-o", "command=", "-p", String(info.pid)]).stdout;

  const claude = process ? serviceClaude(process) : undefined;

  rows.push(
    versionFinding(
      "claude version",
      claude && installedVersion(runtime, claude),
      installedVersion(runtime, "claude"),
      restart,
    ),
  );

  return rows;
}

function claudeAccountFinding(runtime: Runtime, home: string, directory: string): Finding {
  const row = { harness: "opencode", check: `claude account ${directory}` } as const;

  const result = capture(runtime, "claude", ["auth", "status", "--json"], {
    ...runtime.env,
    CLAUDE_CONFIG_DIR: directory.replace(/^~/, home),
  });

  const login = Option.getOrUndefined(Schema.decodeOption(ClaudeLogin)(result.stdout));

  if (login === undefined) {
    return { ...row, status: "unknown", detail: "login status unavailable" };
  }

  if (login.loggedIn) {
    return { ...row, status: "ok", detail: "signed in" };
  }

  return signedOutClaude(runtime, row, `CLAUDE_CONFIG_DIR=${directory} claude auth login`);
}

export function signedOutClaude(
  runtime: Runtime,
  row: Pick<Finding, "harness" | "check">,
  repair: string,
): Finding {
  if (process.platform === "darwin" && runtime.env.SSH_CONNECTION) {
    return {
      ...row,
      status: "unknown",
      detail: "cannot verify over SSH; the login keychain may be unavailable",
    };
  }

  return {
    ...row,
    status: "needs_login",
    detail: "signed out",
    repair,
  };
}

export function claudeAccountFindings(
  runtime: Runtime,
  configDirs: ReadonlyArray<string>,
): Array<Finding> {
  const home = runtime.env.HOME;

  if (!home || !runtime.commandExists("claude")) {
    return [];
  }

  return configDirs.flatMap((directory) =>
    directory === "~/.claude" ? [] : [claudeAccountFinding(runtime, home, directory)],
  );
}
