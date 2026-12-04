import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, test } from "vite-plus/test";

import { writeAgentTrust } from "./agent-trust.ts";
import type { Runtime } from "./runtime.ts";

const directories: Array<string> = [];

afterEach(() => {
  for (const directory of directories.splice(0)) {
    rmSync(directory, { recursive: true, force: true });
  }
});

function runtime(home: string, agy: boolean): Runtime {
  return {
    env: { HOME: home },
    stdout: { write() {} },
    stderr: { write() {} },
    commandExists: (command) => agy && command === "agy",
    run: () => {
      throw new Error("unexpected command");
    },
  };
}

test("trusts project and worktree roots when project-roots is on and agy is installed", () => {
  const home = mkdtempSync(join(tmpdir(), "dotfiles-agent-trust-"));
  directories.push(home);
  const settings = join(home, ".gemini/antigravity-cli/settings.json");
  const roots = [join(home, "projects"), join(home, ".worktrees"), join(home, ".codex/worktrees")];

  writeAgentTrust(runtime(home, false), true);
  assert.equal(existsSync(settings), false);

  writeAgentTrust(runtime(home, true), false);
  assert.equal(existsSync(settings), false);

  writeAgentTrust(runtime(home, true), true);
  const expected = `${JSON.stringify({ trustedWorkspaces: roots }, null, 2)}\n`;
  assert.equal(readFileSync(settings, "utf8"), expected);

  writeAgentTrust(runtime(home, true), true);
  assert.equal(readFileSync(settings, "utf8"), expected);
});
