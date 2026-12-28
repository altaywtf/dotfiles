import { existsSync } from "node:fs";
import { join } from "node:path";

export function runInstalledTask(task: "converge" | "transcripts" | "hygiene") {
  const checkout = join(import.meta.dirname, "..");
  const native = existsSync(join(checkout, "bootstrap/native/active"));
  const command = native ? join(checkout, "dotfiles") : process.execPath;
  const entry = native ? task : join(import.meta.dirname, `${task}-legacy.ts`);

  if (!process.execve) {
    throw new Error("Scheduled updates require Node with process.execve support");
  }

  process.execve(command, [command, entry, ...process.argv.slice(2)], process.env);
}
