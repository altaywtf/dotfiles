#!/usr/bin/env node

import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

const checkout = join(import.meta.dirname, "..");
const native = existsSync(join(checkout, "bootstrap/native/active"));
const launcher = join(checkout, "dotfiles");
const home = process.env.HOME;
const args = process.argv.slice(2);

if (
  home &&
  args[0] === "software-update" &&
  args[1] === "--" &&
  args[2] === join(home, ".local/share/mise/shims/topgrade") &&
  args[3] === "--config" &&
  args[4] === join(home, ".config/topgrade.toml") &&
  args[5] === "--no-tmux" &&
  args[6] === "--no-ask-retry" &&
  args[7] === "--no-self-update" &&
  args[8] === "--notify-end" &&
  args[9] === "on_failure" &&
  args[10] === "--yes" &&
  args.length === 11
) {
  if (!existsSync(args[4]) || /^\s*no_self_update\s*=/m.test(readFileSync(args[4], "utf8"))) {
    const repair = native
      ? [launcher, "converge"]
      : [process.execPath, join(checkout, "maintenance/converge.ts")];

    args.splice(2, args.length - 2, ...repair);
  } else {
    const brew = process.platform === "darwin" ? ["brew_formula", "brew_cask"] : [];
    args.splice(7, 1, "--only", ...brew, "github_cli_extensions", "custom_commands");
  }
}

if (native) {
  if (args[0] !== "software-update" || args[1] !== "--" || !args[2] || !process.env.HOME) {
    console.error("Usage: run.ts <software-update> -- COMMAND [ARGS...]");
    process.exit(2);
  }

  if (!process.execve) {
    throw new Error("Scheduled updates require Node with process.execve support");
  }

  process.execve(launcher, [launcher, ...args], process.env);
} else {
  const { main } = await import("./run-legacy.ts");
  main(args);
}
