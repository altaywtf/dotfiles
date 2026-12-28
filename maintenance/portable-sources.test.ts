import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "vite-plus/test";
import { portableSources } from "./portable-sources.ts";

test("portable sources include committed WAL messages and exclude unrelated data", async () => {
  const home = mkdtempSync(join(tmpdir(), "portable-"));
  const target = join(home, "copy");
  const db = ".local/share/opencode/opencode.db";
  mkdirSync(join(home, ".local/share/opencode"), { recursive: true });
  const input = new DatabaseSync(join(home, db));

  try {
    input.exec(`PRAGMA journal_mode=WAL;
      CREATE TABLE credential(value);
      INSERT INTO credential VALUES('excluded');
      CREATE TABLE session_v2(id,directory,parent_id);
      INSERT INTO session_v2 VALUES('s','/',NULL);
      CREATE TABLE session_message(id,session_id,seq,type,time_created,time_updated,data);
      INSERT INTO session_message VALUES('m','s',1,'user',1,1,'{"credentialID":"excluded","native":"excluded","text":"hello"}');
      CREATE TABLE session_part(session_id,message_id,ordinal,time_updated,data);
      INSERT INTO session_part VALUES('s','m',1,1,'{"native":"excluded"}');
      BEGIN;
      INSERT INTO session_message VALUES('x','s',2,'assistant',2,2,'{}');`);

    for (const path of [".claude/projects/p", ".codex/archived_sessions"]) {
      mkdirSync(join(home, path), { recursive: true });
      writeFileSync(join(home, path, "one.jsonl"), '{"example":true}\n');
    }

    assert.deepEqual(await portableSources(home, target), {
      messages: 1,
      claude: 1,
      codex: 1,
      histories: 0,
    });
    assert.equal(readFileSync(join(target, db)).includes("excluded"), false);
    const copy = new DatabaseSync(join(target, db), { readOnly: true });

    try {
      assert.equal(
        copy.prepare("SELECT data FROM session_message").get()?.data,
        '{"text":"hello"}',
      );
      assert.equal(copy.prepare("SELECT data FROM session_part").get()?.data, "{}");
      assert.throws(() => copy.prepare("SELECT * FROM credential"));
    } finally {
      copy.close();
    }

    await assert.rejects(portableSources(home, target), /EEXIST/);
    writeFileSync(join(home, ".codex/archived_sessions/one.jsonl"), "{");
    await assert.rejects(portableSources(home, join(home, "partial")), /Incomplete transcript/);
    symlinkSync(join(home, ".codex"), join(home, ".claude/projects/link"), "junction");
    await assert.rejects(portableSources(home, join(home, "linked")), /Linked transcript/);
  } finally {
    input.close();
    rmSync(home, { recursive: true, force: true });
  }
});
