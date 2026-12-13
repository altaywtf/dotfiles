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

function readProjects(file: string) {
  const state = new DatabaseSync(file, { readOnly: true, timeout: 5000 });

  try {
    return state
      .prepare(`SELECT id, cwd, CASE
      WHEN json_valid(source) AND json_type(source,'$.subagent') IS NOT NULL THEN 'subagent'
      WHEN source IN ('cli','vscode','exec','mcp','appServer') THEN source
      ELSE 'unknown' END AS source
      FROM threads WHERE typeof(cwd)='text' AND length(cwd)>0`)
      .all();
  } finally {
    state.close();
  }
}

export function snapshotProjects(histories: Array<string>, states: Array<string>, target: string) {
  rmSync(target, { force: true });
  const projects = new DatabaseSync(target);
  let unavailable = 0;

  try {
    projects.exec(`CREATE TABLE threads(id TEXT PRIMARY KEY NOT NULL, cwd TEXT, source TEXT) STRICT;
      BEGIN`);
    const add = projects.prepare("INSERT OR IGNORE INTO threads(id) VALUES (?)");

    for (const file of histories) {
      const history = new DatabaseSync(file, { readOnly: true });

      try {
        for (const row of history
          .prepare("SELECT DISTINCT thread_id FROM thread_items")
          .iterate()) {
          add.run(row.thread_id);
        }
      } finally {
        history.close();
      }
    }

    projects.exec(
      "CREATE TEMP TABLE candidates(id TEXT, cwd TEXT, source TEXT, UNIQUE(id,cwd,source))",
    );

    const candidate = projects.prepare(
      `INSERT OR IGNORE INTO candidates SELECT id, ?, ? FROM threads WHERE id=?`,
    );

    for (const file of states) {
      let rows;

      try {
        rows = readProjects(file);
      } catch {
        unavailable++;
        continue;
      }

      for (const row of rows) {
        candidate.run(row.cwd, row.source, row.id);
      }
    }

    projects.exec(`UPDATE threads SET (cwd, source) =
      (SELECT cwd, source FROM candidates WHERE candidates.id=threads.id GROUP BY id HAVING count(*)=1);
      COMMIT`);

    if (projects.prepare("PRAGMA quick_check").get()?.quick_check !== "ok") {
      throw new Error("Invalid Codex project snapshot.");
    }

    const unmapped = projects
      .prepare("SELECT count(*) AS n FROM threads WHERE cwd IS NULL")
      .get()?.n;

    return { unmapped, unavailable };
  } finally {
    projects.close();
  }
}
