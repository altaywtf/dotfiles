import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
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
  profile = "base",
  extraArgs: ReadonlyArray<string> = [],
) {
  const bin = mkdtempSync(join(tmpdir(), "dotfiles-host-stubs-"));
  temporaryDirectories.push(bin);
  writeFileSync(join(bin, "launchctl"), "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  writeFileSync(join(bin, "systemctl"), "#!/bin/sh\nexit 1\n", { mode: 0o700 });

  return spawnSync(
    join(repoRoot, "bootstrap/apply-dotfiles.ts"),
    ["--profile", profile, ...extraArgs],
    {
      encoding: "utf8",
      env: {
        ...process.env,
        HOME: home,
        PATH: `${bin}:${process.env.PATH}`,
        XDG_CACHE_HOME: join(home, ".cache"),
        XDG_CONFIG_HOME: join(home, ".config"),
        XDG_DATA_HOME: join(home, ".local/share"),
        XDG_STATE_HOME: join(home, ".local/state"),
      },
    },
  );
}

export function runWrapper(home: string, profile = "base"): string {
  const result = runWrapperResult(home, profile);
  assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);

  return result.stdout;
}
