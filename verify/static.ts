#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Console, Effect, FileSystem, Layer, Option } from "effect";
import { join, relative, resolve } from "node:path";
import { CommandRunner } from "../lib/command.ts";
import { fail, runMain } from "../lib/program.ts";

const repoRoot = resolve(import.meta.dirname, "..");

const agentlessSigner = resolve(
  repoRoot,
  "chezmoi/private_dot_local/private_libexec/private_dotfiles/private_executable_git-ssh-sign-agentless",
);

const blackWallpaper = resolve(repoRoot, "bootstrap/darwin/assets/black-wallpaper.plist");

const findEmptyDirectories = Effect.fn("findEmptyDirectories")(function* (root: string) {
  const fs = yield* FileSystem.FileSystem;
  const empty: Array<string> = [];
  const pending = [root];

  while (true) {
    const directory = pending.pop();

    if (directory === undefined) {
      break;
    }

    const entries = yield* fs.readDirectory(directory);

    if (entries.length === 0) {
      empty.push(directory);
      continue;
    }

    for (const entry of entries) {
      const path = join(directory, entry);
      const link = yield* fs.readLink(path).pipe(Effect.option);

      if (Option.isSome(link)) {
        continue;
      }

      if ((yield* fs.stat(path)).type === "Directory") {
        pending.push(path);
      }
    }
  }

  return empty.sort();
});

const runRequired = Effect.fn("runRequired")(function* (
  command: string,
  args: ReadonlyArray<string>,
  label: string,
) {
  const runner = yield* CommandRunner;
  const result = yield* runner.run(command, args, { cwd: repoRoot, env: { NO_COLOR: "1" } });

  if (result.status === 0) {
    return;
  }

  yield* Effect.sync(() => {
    process.stderr.write(result.stdout);
    process.stderr.write(result.stderr);
  });

  return yield* fail(`${label} exited ${result.status}`);
});

const program = Effect.gen(function* () {
  const fs = yield* FileSystem.FileSystem;
  const runner = yield* CommandRunner;

  const listed = yield* runner.run(
    "git",
    ["ls-files", "--cached", "--others", "--exclude-standard", "-z", "--", "*.sh"],
    { cwd: repoRoot },
  );

  if (listed.status !== 0) {
    return yield* fail("cannot discover shell sources");
  }

  const trackedShell = yield* Effect.filter(
    listed.stdout
      .split("\0")
      .filter(Boolean)
      .map((path) => resolve(repoRoot, path)),
    (path) => fs.exists(path),
  );

  const shellFiles = [
    resolve(repoRoot, "dotfiles"),
    ...trackedShell,
    agentlessSigner,
    resolve(
      repoRoot,
      "chezmoi/private_dot_local/private_libexec/private_dotfiles/private_executable_mise-github-token",
    ),
  ];

  yield* Effect.forEach(
    shellFiles,
    (path) => runRequired("bash", ["-n", path], `shell syntax: ${path}`),
    { concurrency: "unbounded" },
  );
  yield* runRequired("shellcheck", shellFiles, "ShellCheck");

  if (yield* fs.exists(resolve(repoRoot, ".github/workflows"))) {
    yield* runRequired("actionlint", [], "Actionlint");
  }

  yield* runRequired("git", ["diff", "--check"], "working-tree diff hygiene");
  yield* runRequired("git", ["diff", "--cached", "--check"], "index diff hygiene");

  if (process.platform === "darwin") {
    yield* runRequired("plutil", ["-lint", blackWallpaper], "desktop wallpaper plist");
  }

  const agentsPath = resolve(repoRoot, "AGENTS.md");
  const claudePath = resolve(repoRoot, "CLAUDE.md");

  if (!(yield* fs.exists(agentsPath))) {
    return yield* fail("missing AGENTS.md");
  }

  const claudeTarget = yield* fs.readLink(claudePath).pipe(Effect.option);

  if (Option.isSome(claudeTarget)) {
    return yield* fail("CLAUDE.md must be a regular file containing @AGENTS.md, not a symlink");
  }

  const claudeContent = yield* fs.readFileString(claudePath).pipe(Effect.option);

  if (Option.isNone(claudeContent) || claudeContent.value.trim() !== "@AGENTS.md") {
    return yield* fail("CLAUDE.md must contain only @AGENTS.md");
  }

  const emptyChezmoiDirs = yield* findEmptyDirectories(resolve(repoRoot, "chezmoi"));

  if (emptyChezmoiDirs.length > 0) {
    const listedDirs = emptyChezmoiDirs.map((path) => relative(repoRoot, path)).join(", ");

    return yield* fail(`empty chezmoi source directories diverge from clean clones: ${listedDirs}`);
  }

  yield* Console.log("ok static repository checks");
}).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

runMain(program);
