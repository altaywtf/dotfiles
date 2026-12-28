#!/usr/bin/env node

import { existsSync } from "node:fs";
import { join } from "node:path";

const checkout = join(import.meta.dirname, "..");

if (existsSync(join(checkout, "bootstrap/native/active"))) {
  const args = process.argv.slice(2);

  if (args[0] !== "software-update" || args[1] !== "--" || !args[2] || !process.env.HOME) {
    console.error("Usage: run.ts <software-update> -- COMMAND [ARGS...]");
    process.exit(2);
  }

  if (!process.execve) {
    throw new Error("Scheduled updates require Node with process.execve support");
  }

  const launcher = join(checkout, "dotfiles");
  process.execve(launcher, [launcher, ...args], process.env);
} else {
  const { main } = await import("./run-legacy.ts");
  main();
}
