import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readlinkSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const repoRoot = resolve(import.meta.dirname, "..");

const temporaryDirectories: Array<string> = [];

export function cleanupFixtures(): void {
  for (const path of temporaryDirectories.splice(0)) {
    rmSync(path, { force: true, recursive: true });
  }
}

type AgentFragmentsFixture = { home: string; root: string };

export function createFixture(): AgentFragmentsFixture {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-agents-local-"));
  temporaryDirectories.push(root);
  const home = join(root, "home");
  mkdirSync(home, { recursive: true });

  return { home, root };
}

export function runWrapperResult(
  home: string,
  profile = "workstation",
  extraArgs: ReadonlyArray<string> = [],
) {
  return spawnSync(
    join(repoRoot, "bootstrap/apply-dotfiles.ts"),
    ["--profile", profile, ...extraArgs],
    {
      encoding: "utf8",
      env: {
        ...process.env,
        HOME: home,
        XDG_CACHE_HOME: join(home, ".cache"),
        XDG_CONFIG_HOME: join(home, ".config"),
        XDG_DATA_HOME: join(home, ".local/share"),
        XDG_STATE_HOME: join(home, ".local/state"),
      },
    },
  );
}

export function runWrapper(home: string, profile = "workstation"): string {
  const result = runWrapperResult(home, profile);
  assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);

  return result.stdout;
}

export function assertManagedLinks(home: string): void {
  assert.equal(existsSync(join(home, ".claude/CLAUDE.md")), false);
  assert.equal(existsSync(join(home, ".grok/AGENTS.md")), false);
  assert.equal(existsSync(join(home, ".gemini/GEMINI.md")), false);
  assert.equal(existsSync(join(home, ".agents/AGENTS.md")), false);
  assert.equal(lstatSync(join(home, ".gemini/config/skills")).isSymbolicLink(), true);
  assert.equal(readlinkSync(join(home, ".gemini/config/skills")), "../../.agents/skills");
}
