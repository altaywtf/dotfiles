#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Console, Effect, Layer } from "effect";
import { resolve } from "node:path";
import { CommandRunner } from "../lib/command.ts";
import { fail, runMain } from "../lib/program.ts";

const repoRoot = resolve(import.meta.dirname, "..");

function containsAny(content: string, values: ReadonlyArray<string>): boolean {
  return values.some((value) => content.includes(value));
}

function allowed(file: string, content: string): boolean {
  switch (file) {
    case "bootstrap/darwin/install-slopwake.ts":
      return containsAny(content, [
        "github.com/uinaf/slopwake/releases/download/",
        "dev.uinaf.slopwake",
      ]);
    case "homebrew/Brewfile.personal":
    case "homebrew/Brewfile.personal-workstation":
      return content.includes("uinaf/tap");
    case "chezmoi/.chezmoitemplates/mise.toml":
    case "chezmoi/private_dot_config/mise/config.toml.tmpl":
    case "docs/software-updates.md":
      return content.includes("uinaf/recall");
    case "renovate.json":
      return containsAny(content, [
        "uinaf/recall",
        "uinaf/slopwake",
        '"github>uinaf/.github:renovate-vite-plus-versions"',
      ]);
    case "verify/profiles.test.ts":
      return content.includes(String.raw`uinaf\/recall`);
    case "LICENSE":
      return content.includes("Copyright (c) 2026 uinaf");
    case "CONTRIBUTING.md":
      return content.includes(
        "https://github.com/uinaf/.github/actions/workflows/sign-dotfiles.yml",
      );
    case "mise.toml":
      return containsAny(content, [
        'identifier "dev.uinaf.dotfiles"',
        'gh api "repos/uinaf/.github/actions/runs/$usage_run/artifacts"',
      ]);
    case ".github/workflows/native.yml":
      return [
        "repo=uinaf/.github",
        "client-id: ${{ vars.UINAF_CI_APP_CLIENT_ID }}",
        "private-key: ${{ secrets.UINAF_CI_APP_PRIVATE_KEY }}",
      ].includes(content.trim());
    case ".github/workflows/verify.yml":
      return containsAny(content, [
        "uses: uinaf/.github/.github/actions/scan@",
        "client-id: ${{ vars.UINAF_CI_APP_CLIENT_ID }}",
        "private-key: ${{ secrets.UINAF_CI_APP_PRIVATE_KEY }}",
      ]);
    case "verify/sandbox.sh":
      return content.includes(
        "~/.claude/plugins/marketplaces/uinaf/.claude-plugin/marketplace.json",
      );
    case "agents/layers.json":
      return /^"(marketplace": "uinaf\/ffss|marketplaceId": "uinaf)",?$/.test(content.trim());
    case "package.json":
    case "pnpm-lock.yaml":
      return content.includes("@uinaf/oxlint-");
    case "pnpm-workspace.yaml":
      return content.trim() === '- "@uinaf/*"';
    case "vite.config.ts":
      return containsAny(content, ["@uinaf/oxlint-config", '"uinaf/no-comments"']);
    case "homebrew/verify/brew-bundle.test.ts":
      return content.includes("uinaf/tap");
    default:
      return false;
  }
}

const program = Effect.gen(function* () {
  const runner = yield* CommandRunner;

  const contentScan = yield* runner.run("git", [
    "-C",
    repoRoot,
    "grep",
    "--untracked",
    "-n",
    "-i",
    "uinaf",
    "--",
    ":!verify/vendor-neutral.ts",
  ]);

  if (contentScan.status !== 0 && contentScan.status !== 1) {
    return yield* fail(
      `vendor-neutral scan failed with git grep status ${contentScan.status}`,
      contentScan.status,
    );
  }

  const pathScan = yield* runner.run("git", [
    "-C",
    repoRoot,
    "ls-files",
    "--cached",
    "--others",
    "--exclude-standard",
  ]);

  if (pathScan.status !== 0) {
    return yield* fail(
      `vendor-neutral path scan failed with status ${pathScan.status}`,
      pathScan.status,
    );
  }

  let unexpected = false;

  for (const path of pathScan.stdout.split(/\r?\n/).filter((value) => /uinaf/i.test(value))) {
    yield* Console.error(`unexpected vendor branding in path: ${path}`);
    unexpected = true;
  }

  for (const line of contentScan.stdout.split(/\r?\n/).filter(Boolean)) {
    const first = line.indexOf(":");
    const second = line.indexOf(":", first + 1);
    const file = line.slice(0, first);
    const lineNumber = line.slice(first + 1, second);
    const content = line.slice(second + 1);

    if (!allowed(file, content)) {
      yield* Console.error(`unexpected vendor branding: ${file}:${lineNumber}:${content}`);
      unexpected = true;
    }
  }

  if (unexpected) {
    return yield* fail("owner-name boundary failed");
  }

  yield* Console.log("ok owner names are limited to external coordinates");
}).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

runMain(program);
