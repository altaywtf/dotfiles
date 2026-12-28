#!/usr/bin/env node

import { existsSync } from "node:fs";
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { needsRepair } from "./topgrade-config.ts";

const checkout = join(import.meta.dirname, "..");
const native = existsSync(join(checkout, "bootstrap/native/active"));
const launcher = join(checkout, "dotfiles");
const home = process.env.HOME;
const args = process.argv.slice(2);
const brew = process.platform === "darwin" ? ["brew_formula", "brew_cask"] : [];
const steps = ["--only", ...brew, "github_cli_extensions", "custom_commands"];
const options = ["--no-tmux", "--no-ask-retry", "--no-self-update", "--notify-end"];
const flags = args.slice(5);

const daemon =
  process.platform === "darwin" &&
  isDeepStrictEqual(flags, [...steps, ...options, "never", "--yes"]);

if (
  home &&
  args[0] === "software-update" &&
  args[1] === "--" &&
  args[2] === join(home, ".local/share/mise/shims/topgrade") &&
  args[3] === "--config" &&
  args[4] === join(home, ".config/topgrade.toml") &&
  (daemon || isDeepStrictEqual(flags, [...options, "on_failure", "--yes"]))
) {
  if (needsRepair(args[4])) {
    args.splice(
      2,
      args.length - 2,
      process.execPath,
      join(checkout, "maintenance/repair-topgrade.ts"),
    );
  } else {
    args.splice(args.indexOf("--no-self-update"), 1, ...(daemon ? [] : steps));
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
