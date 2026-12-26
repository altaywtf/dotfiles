import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { lstatSync, mkdirSync, mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import type { TestContext } from "vite-plus/test";

import { templateData } from "../profiles/selection.ts";

const repoRoot = resolve(import.meta.dirname, "..");
const sourceDir = resolve(repoRoot, "chezmoi");

export function temporaryRoot(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-homes-"));
  t.onTestFinished(() => rmSync(root, { recursive: true, force: true }));

  return root;
}

export async function runApply(
  profile: string,
  fixtureRoot: string,
  options: { source?: string; temporarySource?: boolean } = {},
) {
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

  const data = JSON.stringify({
    ...templateData(profile),
    temporarySource: options.temporarySource ?? false,
  });

  await promisify(execFile)(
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
    },
  );
  assert.ok(realpathSync(paths.home).startsWith(`${realpathSync(fixtureRoot)}/`));
  assert.equal(
    lstatSync(join(paths.home, ".config/dotfiles/profile"), { throwIfNoEntry: false }),
    undefined,
  );

  return paths.home;
}
