import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, realpathSync } from "node:fs";
import { join, resolve } from "node:path";

import { templateData } from "../profiles/selection.ts";

const repoRoot = resolve(import.meta.dirname, "..");
const sourceDir = resolve(repoRoot, "chezmoi");

export function runApply(
  profile: string,
  fixtureRoot: string,
  options: { source?: string; temporarySource?: boolean } = {},
): Promise<void> {
  const paths = {
    home: join(fixtureRoot, "home"),
    config: join(fixtureRoot, "xdg/config"),
    cache: join(fixtureRoot, "xdg/cache"),
    data: join(fixtureRoot, "xdg/data"),
    state: join(fixtureRoot, "xdg/state"),
    temp: join(fixtureRoot, "tmp"),
    git: join(fixtureRoot, "gitconfig"),
  };

  mkdirSync(paths.home, { recursive: true });
  mkdirSync(paths.temp, { recursive: true });

  for (const path of Object.values(paths)) {
    assert.ok(resolve(path).startsWith(`${resolve(fixtureRoot)}/`));
  }

  return new Promise((finish, reject) => {
    const data = JSON.stringify({
      ...templateData(profile),
      temporarySource: options.temporarySource ?? false,
    });

    const child = spawn(
      "chezmoi",
      [
        "--source",
        options.source ?? sourceDir,
        "--destination",
        paths.home,
        "--override-data",
        data,
        "--force",
        "apply",
      ],
      {
        cwd: repoRoot,
        env: {
          ...process.env,
          HOME: paths.home,
          XDG_CONFIG_HOME: paths.config,
          XDG_CACHE_HOME: paths.cache,
          XDG_DATA_HOME: paths.data,
          XDG_STATE_HOME: paths.state,
          TMPDIR: paths.temp,
          GIT_CONFIG_GLOBAL: paths.git,
          GIT_CONFIG_NOSYSTEM: "1",
          GIT_TERMINAL_PROMPT: "0",
        },
        stdio: ["ignore", "pipe", "pipe"],
      },
    );

    const output: Array<Buffer> = [];
    child.stdout.on("data", (chunk: Buffer) => output.push(chunk));
    child.stderr.on("data", (chunk: Buffer) => output.push(chunk));
    child.on("error", reject);
    child.on("close", (status) => {
      if (status !== 0) {
        reject(new Error(Buffer.concat(output).toString()));

        return;
      }

      if (profile === "agent") {
        assert.equal(existsSync(join(paths.home, ".gitconfig")), false);
        assert.equal(existsSync(join(paths.home, ".agents")), false);
        assert.equal(existsSync(join(paths.home, ".zshrc")), false);
        finish();

        return;
      }

      assert.equal(existsSync(join(paths.home, ".config/dotfiles/profile")), false);
      assert.ok(realpathSync(paths.home).startsWith(`${realpathSync(fixtureRoot)}/`));
      finish();
    });
  });
}
