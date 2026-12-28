#!/usr/bin/env node

import { spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

const home = process.env.HOME;

if (!home || process.argv.length !== 2) {
  process.exit(2);
}

const checkout = join(import.meta.dirname, "..");
const options = { stdio: "inherit" } as const;

const result = existsSync(join(checkout, "bootstrap/native/active"))
  ? spawnSync(join(checkout, "dotfiles"), ["converge"], options)
  : spawnSync(process.execPath, [join(checkout, "maintenance/converge.ts")], options);

if (result.error) {
  throw result.error;
}

if (result.status !== 0) {
  process.exit(result.status ?? 1);
}

const config = readFileSync(join(home, ".config/topgrade.toml"), "utf8");

if (!config.trim() || /^\s*no_self_update\s*=/m.test(config)) {
  console.error(
    "Topgrade configuration still needs repair. Check local changes and run ./dotfiles apply.",
  );
  process.exitCode = 1;
}
