import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Predicate } from "effect";
import { onTestFinished } from "vite-plus/test";
import type { Runtime } from "./runtime.ts";

export function agentDirectories() {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-agents-"));
  onTestFinished(() => rmSync(root, { force: true, recursive: true }));
  const repoDir = join(root, "repo");
  const home = join(root, "home");
  mkdirSync(join(repoDir, "agents"), { recursive: true });
  mkdirSync(join(repoDir, "profiles"));
  mkdirSync(join(home, ".local/state/dotfiles/agents"), { recursive: true });

  return { repoDir, home };
}

class BufferWriter {
  value = "";
  write(message: string): void {
    this.value += message;
  }
}

export type Reply = Partial<ReturnType<Runtime["run"]>>;

export class FixtureRuntime implements Runtime {
  profile = "workstation";
  readonly repoDir: string;
  readonly env: NodeJS.ProcessEnv;
  readonly stdout = new BufferWriter();
  readonly stderr = new BufferWriter();
  readonly installedCommands: Set<string>;
  readonly calls: Array<string> = [];
  readonly cwd = new Map<string, string | undefined>();
  readonly replies = new Map<string, Reply | (() => Reply)>();

  constructor(
    repoDir: string,
    home: string,
    commands: ReadonlyArray<string> = ["claude", "codex"],
  ) {
    this.repoDir = repoDir;
    this.env = { HOME: home };
    this.installedCommands = new Set(commands);
  }

  commandExists(command: string) {
    return this.installedCommands.has(command);
  }

  allow(...commands: Array<string>) {
    for (const command of commands) {
      this.replies.set(command, {});
    }
  }

  fail(command: string, stderr: string) {
    this.replies.set(command, { status: 1, stderr });
  }

  argsFor(binary: string) {
    const prefix = `${binary} `;

    return this.calls
      .filter((call) => call.startsWith(prefix))
      .map((call) => call.slice(prefix.length));
  }

  run(command: string, args: ReadonlyArray<string>, options?: Parameters<Runtime["run"]>[2]) {
    if (command.endsWith("/resolve-profile.ts")) {
      return args[0] === "--expected" && args[1] !== this.profile
        ? { status: 3, stdout: "", stderr: "unsupported profile" }
        : { status: 0, stdout: `${this.profile}\n`, stderr: "" };
    }

    const call = [command, ...args].join(" ");
    this.calls.push(call);
    this.cwd.set(call, options?.cwd);
    const directory = options?.env?.CLAUDE_CONFIG_DIR;
    const key = directory === undefined ? call : `${directory} ${call}`;
    const reply = this.replies.get(key);

    if (reply === undefined) {
      onTestFinished(() => assert.fail(`Unexpected command: ${key}`));
      throw new Error(`Unexpected command: ${key}`);
    }

    return {
      status: 0,
      stdout: "",
      stderr: "",
      ...(Predicate.isFunction(reply) ? reply() : reply),
    };
  }
}
