#!/usr/bin/env node

import assert from "node:assert/strict";
import { Console, Effect } from "effect";
import { spawn } from "node:child_process";
import {
  cpSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  readlinkSync,
  realpathSync,
  rmSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { runMain, toCliFailure } from "../lib/program.ts";

import { readProfileModel } from "../profiles/model.ts";

const repoRoot = resolve(import.meta.dirname, "..");
const sourceDir = resolve(repoRoot, "chezmoi");

const profiles = Object.keys(
  readProfileModel(join(sourceDir, ".chezmoidata/profiles.json")).profiles,
);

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
      dotfilesProfile: profile,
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

      const storedProfile = readFileSync(
        join(paths.home, ".config/dotfiles/profile"),
        "utf8",
      ).trim();

      assert.equal(storedProfile, profile);
      assert.equal(existsSync(join(paths.home, ".gemini/GEMINI.md")), false);
      assert.equal(readlinkSync(join(paths.home, ".gemini/config/skills")), "../../.agents/skills");
      assert.ok(realpathSync(paths.home).startsWith(`${realpathSync(fixtureRoot)}/`));
      finish();
    });
  });
}

async function verifyProfiles(): Promise<void> {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-homes-"));

  try {
    const results = await Promise.allSettled(
      profiles.map((profile) => runApply(profile, join(root, profile))),
    );

    const failure = results.find((result) => result.status === "rejected");

    if (failure?.status === "rejected") {
      throw failure.reason;
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

function filesReferencing(directory: string, needle: string): Array<string> {
  return readdirSync(directory, { recursive: true, encoding: "utf8" })
    .map((entry) => join(directory, entry))
    .filter((path) => lstatSync(path).isFile() && readFileSync(path, "utf8").includes(needle));
}

async function verifyTemporarySource(): Promise<void> {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-temporary-source-"));

  try {
    const checkout = join(root, "checkout");
    cpSync(sourceDir, join(checkout, "chezmoi"), { recursive: true });
    await runApply("devbox", join(root, "persistent"), { source: join(checkout, "chezmoi") });
    assert.notDeepEqual(filesReferencing(join(root, "persistent/home"), checkout), []);
    await runApply("devbox", join(root, "scoped"), {
      source: join(checkout, "chezmoi"),
      temporarySource: true,
    });
    rmSync(checkout, { recursive: true });
    assert.deepEqual(filesReferencing(join(root, "scoped/home"), checkout), []);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

if (process.argv[1] && import.meta.filename === resolve(process.argv[1])) {
  runMain(
    Effect.tryPromise({
      try: () => Promise.all([verifyProfiles(), verifyTemporarySource()]),
      catch: toCliFailure,
    }).pipe(Effect.tap(() => Console.log("ok all profiles apply in disposable homes"))),
  );
}
