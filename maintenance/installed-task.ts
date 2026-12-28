import { existsSync } from "node:fs";
import { join } from "node:path";

export function handOffIfActive(task: "converge" | "transcripts" | "hygiene") {
  const checkout = join(import.meta.dirname, "..");

  if (!existsSync(join(checkout, "bootstrap/native/active"))) {
    return;
  }

  const command = join(checkout, "dotfiles");

  if (!process.execve) {
    throw new Error("Scheduled updates require Node with process.execve support");
  }

  process.execve(command, [command, task, ...process.argv.slice(2)], process.env);
}
