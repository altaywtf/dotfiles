import { backup, DatabaseSync } from "node:sqlite";
import { rmSync } from "node:fs";

export async function snapshotHistory(source: string, target: string): Promise<void> {
  rmSync(target, { force: true });
  const input = new DatabaseSync(source, { readOnly: true, timeout: 5000 });

  try {
    input.exec("BEGIN");
    await backup(input, target, { rate: 1024 });
  } finally {
    input.close();
  }

  const copy = new DatabaseSync(target, { readOnly: true });

  try {
    if (
      copy.prepare("PRAGMA quick_check").get()?.quick_check !== "ok" ||
      !copy.prepare("SELECT thread_id FROM thread_items LIMIT 1").get()
    ) {
      throw new Error("Invalid or empty Codex history snapshot.");
    }
  } finally {
    copy.close();
  }
}
