import { readFileSync } from "node:fs";

export function needsRepair(path: string): boolean {
  try {
    const config = readFileSync(path, "utf8");

    return !config.trim() || /^\s*no_self_update\s*=/m.test(config);
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));

    return true;
  }
}
