import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import {
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { Option, Schema } from "effect";
import { afterEach, test } from "vite-plus/test";

import { main, syncUserStore } from "./user-store.ts";
import type { Runtime } from "./runtime.ts";

const repoRoot = resolve(import.meta.dirname, "..");

const SyncRequest = Schema.Struct({
  v: Schema.Literal(1),
  id: Schema.String,
  relPaths: Schema.Array(Schema.String),
  createdAtMs: Schema.Literal(0),
  kind: Schema.Literal("push"),
});

const directories: Array<string> = [];

afterEach(() => {
  for (const directory of directories.splice(0)) {
    rmSync(directory, { recursive: true, force: true });
  }
});

class BufferWriter {
  value = "";

  write(message: string): void {
    this.value += message;
  }
}

function runtime(repoDir: string, home: string): Runtime & { stdout: BufferWriter } {
  return {
    env: { HOME: home },
    repoDir,
    stdout: new BufferWriter(),
    stderr: new BufferWriter(),
    commandExists: () => false,
    run: () => {
      throw new Error("unexpected command");
    },
  };
}

function fixtureRepo(root: string, skills: Array<{ name: string; source: string }> = []): string {
  const repoDir = join(root, "repo");
  mkdirSync(join(repoDir, "chezmoi/.chezmoidata"), { recursive: true });
  mkdirSync(join(repoDir, "agents/skills"), { recursive: true });
  mkdirSync(join(repoDir, "agents/plugins"), { recursive: true });
  writeFileSync(
    join(repoDir, "chezmoi/.chezmoidata/profiles.json"),
    readFileSync(join(repoRoot, "chezmoi/.chezmoidata/profiles.json")),
  );

  for (const layer of ["developer", "workstation", "devbox", "personal"]) {
    writeFileSync(
      join(repoDir, "agents/skills", `${layer}.json`),
      JSON.stringify({ skills: layer === "developer" ? skills : [] }),
    );
    writeFileSync(
      join(repoDir, "agents/plugins", `${layer}.json`),
      JSON.stringify({
        plugins:
          layer === "developer"
            ? [
                {
                  marketplace: "example/plugin",
                  name: "example",
                  harnesses: ["grok-build"],
                },
              ]
            : [],
      }),
    );
  }

  return repoDir;
}

function storePath(home: string, id = "u1"): string {
  return join(home, ".grok/agent-host-daemon/cursor_agent_stores", id);
}

function sha256(content: Buffer): string {
  return createHash("sha256").update(content).digest("hex");
}

function seedIndex(store: string): DatabaseSync {
  mkdirSync(join(store, ".sync"), { recursive: true });
  const db = new DatabaseSync(join(store, ".sync/index.sqlite"));
  db.exec(`
    CREATE TABLE files (
      rel_path TEXT PRIMARY KEY,
      last_synced_sha TEXT NOT NULL,
      size INTEGER NOT NULL,
      state TEXT NOT NULL,
      direction TEXT NOT NULL,
      last_synced_ms INTEGER NOT NULL
    );
    CREATE TABLE pending_deletes (
      rel_path TEXT PRIMARY KEY,
      base_etag TEXT NOT NULL,
      requested_at_ms INTEGER NOT NULL
    );
    CREATE TABLE reap_guard_held_deletes (
      rel_path TEXT PRIMARY KEY,
      base_etag TEXT NOT NULL,
      requested_at_ms INTEGER NOT NULL
    );
  `);

  return db;
}

function seedIndexFile(
  db: DatabaseSync,
  relPath: string,
  options: {
    content?: string;
    bytes?: Buffer;
    sha?: string;
    size?: number;
    state: "live" | "tombstoned";
    direction: "pulled" | "pushed";
    lastSyncedMs: number;
  },
): void {
  const bytes =
    options.bytes ??
    (options.content === undefined ? undefined : Buffer.from(options.content, "utf8"));

  const hash = options.sha ?? (bytes === undefined ? "" : sha256(bytes));
  const size = options.size ?? bytes?.byteLength ?? 0;

  db.prepare(
    `INSERT INTO files (rel_path, last_synced_sha, size, state, direction, last_synced_ms)
     VALUES (?, ?, ?, ?, ?, ?)
     ON CONFLICT(rel_path) DO UPDATE SET
       last_synced_sha = excluded.last_synced_sha,
       size = excluded.size,
       state = excluded.state,
       direction = excluded.direction,
       last_synced_ms = excluded.last_synced_ms`,
  ).run(relPath, hash, size, options.state, options.direction, options.lastSyncedMs);
}

function skillSource(home: string, name: string, body: string): void {
  const directory = join(home, ".agents/skills", name);
  mkdirSync(directory, { recursive: true });
  writeFileSync(join(directory, "SKILL.md"), body);
  writeFileSync(join(directory, "note.txt"), "note\n");
  symlinkSync(join(directory, "note.txt"), join(directory, "alias.txt"));
}

function pluginSkill(home: string): void {
  const directory = join(home, ".cursor/plugins/local/example/skills/extra");
  mkdirSync(directory, { recursive: true });
  mkdirSync(join(home, ".cursor/plugins/local/example/.cursor-plugin"), { recursive: true });
  writeFileSync(join(directory, "SKILL.md"), "---\nname: extra\n---\n");
  writeFileSync(
    join(home, ".cursor/plugins/local/example/.cursor-plugin/plugin.json"),
    '{"name":"example"}\n',
  );
}

function markPublished(store: string): void {
  const directory = join(store, ".sync/path-sync-requests");
  const request = readdirSync(directory).find((name) => name.endsWith(".json"));
  assert.ok(request);

  const body = Schema.decodeUnknownSync(SyncRequest)(
    JSON.parse(readFileSync(join(directory, request), "utf8")),
  );

  const db = new DatabaseSync(join(store, ".sync/index.sqlite"));

  const readExisting = db.prepare(
    "SELECT last_synced_sha, size, direction FROM files WHERE rel_path = ?",
  );

  const clearPending = db.prepare("DELETE FROM pending_deletes WHERE rel_path = ?");
  const clearHeld = db.prepare("DELETE FROM reap_guard_held_deletes WHERE rel_path = ?");

  for (const relPath of body.relPaths) {
    const filePath = join(store, "files", relPath);
    clearPending.run(relPath);
    clearHeld.run(relPath);

    if (existsSync(filePath)) {
      const bytes = readFileSync(filePath);
      seedIndexFile(db, relPath, {
        bytes,
        state: "live",
        direction: "pushed",
        lastSyncedMs: Date.now() + 10_000,
      });
    } else {
      const ExistingRow = Schema.Struct({
        last_synced_sha: Schema.String,
        size: Schema.Finite,
        direction: Schema.Literals(["pulled", "pushed"]),
      });

      const decoded = Schema.decodeUnknownOption(ExistingRow)(readExisting.get(relPath));
      const existing = Option.isSome(decoded) ? decoded.value : undefined;

      seedIndexFile(db, relPath, {
        sha: existing?.last_synced_sha ?? "",
        size: existing?.size ?? 0,
        state: "tombstoned",
        direction: existing?.direction ?? "pushed",
        lastSyncedMs: Date.now() + 10_000,
      });
    }
  }

  db.close();
}

function readRequest(path: string) {
  return Schema.decodeUnknownSync(SyncRequest)(JSON.parse(readFileSync(path, "utf8")));
}

const PublicationRecord = Schema.Struct({
  digest: Schema.String,
  requestedAt: Schema.Finite,
  paths: Schema.Array(Schema.String),
});

const DeletionRecord = Schema.Struct({
  requestedAt: Schema.Finite,
  paths: Schema.Array(Schema.String),
});

const UserStoreLock = Schema.Struct({
  version: Schema.Literal(1),
  skills: Schema.Array(Schema.String),
  publications: Schema.optional(Schema.Record(Schema.String, PublicationRecord)),
  deletions: Schema.optional(Schema.Record(Schema.String, DeletionRecord)),
});

function readLock(path: string) {
  return Schema.decodeUnknownSync(UserStoreLock)(JSON.parse(readFileSync(path, "utf8")));
}

function requests(store: string): Array<string> {
  const directory = join(store, ".sync/path-sync-requests");

  return existsSync(directory)
    ? readdirSync(directory).filter((name) => name.endsWith(".json"))
    : [];
}

test("prints usage and rejects an unknown argument", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const active = runtime(join(root, "repo"), join(root, "home"));

  assert.equal(main(["--help"], active), 0);
  assert.match(active.stdout.value, /Usage: \.\/agents\/user-store\.ts/);
  assert.equal(main(["--unknown"], active), 2);
});

test("leaves the user store alone when local skill sync is off", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root);
  const active = runtime(repoDir, home);

  syncUserStore(active, "developer", { appInstalled: () => false });

  assert.match(active.stdout.value, /leaving the user store alone/);
  assert.equal(existsSync(storePath(home)), false);
});

test("fails closed when the switch is on and the app is absent", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const repoDir = fixtureRepo(root);

  assert.throws(
    () =>
      syncUserStore(runtime(repoDir, join(root, "home")), "workstation", {
        appInstalled: () => false,
      }),
    /Grok Build app is not installed/,
  );
});

test("fails closed unless exactly one user store checkout exists", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root);

  const run = () =>
    syncUserStore(runtime(repoDir, home), "workstation", { appInstalled: () => true });

  assert.throws(run, /checkout is missing/);
  mkdirSync(storePath(home, "u1"), { recursive: true });
  mkdirSync(storePath(home, "u2"), { recursive: true });
  assert.throws(run, /refusing to choose/);
  assert.throws(() => {
    try {
      run();
    } catch (error) {
      assert.equal(error instanceof Error && error.message.includes("u1"), false);
      throw error;
    }
  }, /refusing to choose/);
});

test("copies real skill files, requests a push, and skips a skill the lock does not own", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");

  const repoDir = fixtureRepo(root, [
    { name: "demo", source: "https://example.com/demo" },
    { name: "manual", source: "https://example.com/manual" },
  ]);

  skillSource(home, "demo", "---\nname: demo\n---\n");
  skillSource(home, "manual", "---\nname: manual\n---\n");
  pluginSkill(home);
  const store = storePath(home);
  seedIndex(store).close();
  mkdirSync(join(store, "files/skills/manual"), { recursive: true });
  writeFileSync(join(store, "files/skills/manual/SKILL.md"), "leave me\n");
  const active = runtime(repoDir, home);

  syncUserStore(active, "workstation", {
    appInstalled: () => true,
    afterEnqueue: () => markPublished(store),
  });

  const demo = join(store, "files/skills/demo");
  assert.equal(readFileSync(join(demo, "SKILL.md"), "utf8"), "---\nname: demo\n---\n");
  assert.equal(readFileSync(join(demo, "alias.txt"), "utf8"), "note\n");
  assert.equal(lstatSync(join(demo, "alias.txt")).isSymbolicLink(), false);
  assert.equal(
    readFileSync(join(store, "files/skills/extra/SKILL.md"), "utf8"),
    "---\nname: extra\n---\n",
  );
  assert.equal(readFileSync(join(store, "files/skills/manual/SKILL.md"), "utf8"), "leave me\n");
  assert.match(active.stdout.value, /Leaving manual/);
  assert.doesNotMatch(active.stdout.value, /cursor_agent_stores/);

  const [request] = requests(store);
  assert.ok(request);
  assert.equal(statSync(join(store, ".sync/path-sync-requests", request)).mode & 0o777, 0o600);
  const body = readRequest(join(store, ".sync/path-sync-requests", request));
  assert.equal(request, `${body.id}.json`);
  assert.equal(body.v, 1);
  assert.equal(body.createdAtMs, 0);
  assert.equal(body.kind, "push");
  assert.ok(body.relPaths.includes("skills/demo/SKILL.md"));
  assert.ok(body.relPaths.includes("skills/demo/alias.txt"));
  assert.ok(body.relPaths.includes("skills/extra/SKILL.md"));
  assert.equal(body.relPaths.includes("skills/manual/SKILL.md"), false);
  assert.equal(
    existsSync(join(store, ".sync/path-sync-requests", `${body.id}.json.partial`)),
    false,
  );

  const lock = readLock(join(home, ".local/state/dotfiles/agents/user-store.lock.json"));
  assert.deepEqual(lock.skills, ["demo", "extra"]);

  rmSync(join(store, ".sync/path-sync-requests", request));
  syncUserStore(active, "workstation", { appInstalled: () => true, publishTimeoutMs: 0 });
  assert.deepEqual(requests(store), []);
});

test("does not report a changed skill as published until the index is pushed again", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root, [{ name: "demo", source: "https://example.com/demo" }]);
  writeFileSync(join(repoDir, "agents/plugins/developer.json"), '{"plugins":[]}');
  skillSource(home, "demo", "---\nname: demo\n---\n");
  const store = storePath(home);
  seedIndex(store).close();

  assert.throws(
    () =>
      syncUserStore(runtime(repoDir, home), "workstation", {
        appInstalled: () => true,
        publishTimeoutMs: 0,
      }),
    /not published yet/,
  );
  assert.equal(requests(store).length, 1);
  assert.equal(
    readLock(join(home, ".local/state/dotfiles/agents/user-store.lock.json")).skills.includes(
      "demo",
    ),
    true,
  );

  const db = new DatabaseSync(join(store, ".sync/index.sqlite"));

  for (const file of ["SKILL.md", "note.txt", "alias.txt"]) {
    seedIndexFile(db, `skills/demo/${file}`, {
      content: "stale content\n",
      state: "live",
      direction: "pushed",
      lastSyncedMs: 1,
    });
  }

  db.close();
  rmSync(join(store, ".sync/path-sync-requests"), { recursive: true, force: true });
  assert.throws(
    () =>
      syncUserStore(runtime(repoDir, home), "workstation", {
        appInstalled: () => true,
        publishTimeoutMs: 0,
      }),
    /not published yet/,
  );
  assert.equal(requests(store).length, 1);
});

test("requests a file removed from a managed skill", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root, [{ name: "demo", source: "https://example.com/demo" }]);
  writeFileSync(join(repoDir, "agents/plugins/developer.json"), '{"plugins":[]}');
  skillSource(home, "demo", "---\nname: demo\n---\n");
  writeFileSync(join(home, ".agents/skills/demo/obsolete.txt"), "old\n");
  const store = storePath(home);
  seedIndex(store).close();

  syncUserStore(runtime(repoDir, home), "workstation", {
    appInstalled: () => true,
    afterEnqueue: () => markPublished(store),
  });
  rmSync(join(store, ".sync/path-sync-requests"), { recursive: true, force: true });
  rmSync(join(home, ".agents/skills/demo/obsolete.txt"));

  assert.throws(
    () =>
      syncUserStore(runtime(repoDir, home), "workstation", {
        appInstalled: () => true,
        publishTimeoutMs: 0,
      }),
    /not published yet/,
  );
  const [request] = requests(store);
  assert.ok(request);
  assert.ok(
    readRequest(join(store, ".sync/path-sync-requests", request)).relPaths.includes(
      "skills/demo/obsolete.txt",
    ),
  );
  assert.equal(existsSync(join(store, "files/skills/demo/obsolete.txt")), false);

  rmSync(join(store, ".sync/path-sync-requests"), { recursive: true, force: true });
  assert.throws(
    () =>
      syncUserStore(runtime(repoDir, home), "workstation", {
        appInstalled: () => true,
        publishTimeoutMs: 0,
      }),
    /not published yet/,
  );
  const [retry] = requests(store);
  assert.ok(retry);
  assert.ok(
    readRequest(join(store, ".sync/path-sync-requests", retry)).relPaths.includes(
      "skills/demo/obsolete.txt",
    ),
  );
});

test("keeps requesting a removed skill until its tombstone is pushed", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root, [{ name: "demo", source: "https://example.com/demo" }]);
  writeFileSync(join(repoDir, "agents/plugins/developer.json"), '{"plugins":[]}');
  skillSource(home, "demo", "---\nname: demo\n---\n");
  const store = storePath(home);
  seedIndex(store).close();

  syncUserStore(runtime(repoDir, home), "workstation", {
    appInstalled: () => true,
    afterEnqueue: () => markPublished(store),
  });
  writeFileSync(join(repoDir, "agents/skills/developer.json"), JSON.stringify({ skills: [] }));
  rmSync(join(store, ".sync/path-sync-requests"), { recursive: true, force: true });

  assert.throws(
    () =>
      syncUserStore(runtime(repoDir, home), "workstation", {
        appInstalled: () => true,
        publishTimeoutMs: 0,
      }),
    /not published yet/,
  );
  assert.equal(existsSync(join(store, "files/skills/demo")), false);
  rmSync(join(store, ".sync/path-sync-requests"), { recursive: true, force: true });
  assert.throws(
    () =>
      syncUserStore(runtime(repoDir, home), "workstation", {
        appInstalled: () => true,
        publishTimeoutMs: 0,
      }),
    /not published yet/,
  );
  const [request] = requests(store);
  assert.ok(request);
  assert.ok(
    readRequest(join(store, ".sync/path-sync-requests", request)).relPaths.includes(
      "skills/demo/SKILL.md",
    ),
  );
});

test("recovers the owned skill before validating a broken source after interruption", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root, [{ name: "demo", source: "https://example.com/demo" }]);
  writeFileSync(join(repoDir, "agents/plugins/developer.json"), '{"plugins":[]}');
  skillSource(home, "demo", "working");
  const store = storePath(home);
  seedIndex(store).close();
  const active = runtime(repoDir, home);
  const limits = { appInstalled: () => true, afterEnqueue: () => markPublished(store) };
  syncUserStore(active, "workstation", limits);

  const previous = join(store, ".dotfiles-previous");
  const target = join(store, "files/skills/demo");
  mkdirSync(previous, { recursive: true });
  renameSync(target, join(previous, "demo"));
  const source = join(home, ".agents/skills/demo/SKILL.md");
  rmSync(source);
  assert.throws(() => syncUserStore(active, "workstation", limits), /not installed/);
  assert.equal(readFileSync(join(target, "SKILL.md"), "utf8"), "working");

  writeFileSync(source, "updated");
  syncUserStore(active, "workstation", limits);
  assert.equal(readFileSync(join(target, "SKILL.md"), "utf8"), "updated");
  assert.ok(!existsSync(join(previous, "demo")));
});

test("never publishes a same-name plugin from another marketplace or a linked cache", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root);
  const store = storePath(home);
  seedIndex(store).close();
  const cache = join(home, ".cursor/plugins/cache");
  const other = join(cache, "other/example/abc");
  mkdirSync(join(other, "skills/foreign"), { recursive: true });
  writeFileSync(join(other, ".cache-complete"), "");
  writeFileSync(join(other, "skills/foreign/SKILL.md"), "wrong");
  symlinkSync(join(cache, "other"), join(cache, "example-plugin"));
  const active = runtime(repoDir, home);
  const limits = { appInstalled: () => true, afterEnqueue: () => markPublished(store) };
  assert.throws(() => syncUserStore(active, "workstation", limits), /not installed/);
  assert.ok(!existsSync(join(store, "files/skills/foreign")));

  rmSync(join(cache, "example-plugin"));
  const right = join(cache, "example-plugin/example/def");
  mkdirSync(join(right, "skills/current"), { recursive: true });
  writeFileSync(join(right, ".cache-complete"), "");
  writeFileSync(join(right, "skills/current/SKILL.md"), "right");
  syncUserStore(active, "workstation", limits);
  assert.equal(readFileSync(join(store, "files/skills/current/SKILL.md"), "utf8"), "right");
});

test("leaves the store untouched when a later skill fails validation", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");

  const repoDir = fixtureRepo(root, [
    { name: "demo", source: "https://example.com/demo" },
    { name: "extra", source: "https://example.com/extra" },
  ]);

  writeFileSync(join(repoDir, "agents/plugins/developer.json"), '{"plugins":[]}');
  skillSource(home, "demo", "---\nname: demo\n---\n");
  const extra = join(home, ".agents/skills/extra");
  mkdirSync(extra, { recursive: true });
  writeFileSync(join(extra, "SKILL.md"), "---\nname: extra\n---\n");
  writeFileSync(join(root, "outside"), "nope\n");
  symlinkSync(join(root, "outside"), join(extra, "secret.txt"));
  const store = storePath(home);
  seedIndex(store).close();

  assert.throws(
    () => syncUserStore(runtime(repoDir, home), "workstation", { appInstalled: () => true }),
    /escapes the skill root/,
  );
  assert.equal(existsSync(join(store, "files/skills/demo")), false);
  assert.equal(existsSync(join(home, ".local/state/dotfiles/agents/user-store.lock.json")), false);
});

test("removes a managed skill and refuses a symlink that escapes the skill", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root);
  writeFileSync(join(repoDir, "agents/plugins/developer.json"), '{"plugins":[]}');
  const store = storePath(home);
  const db = seedIndex(store);
  seedIndexFile(db, "skills/stale/SKILL.md", {
    content: "stale\n",
    state: "live",
    direction: "pushed",
    lastSyncedMs: 1,
  });
  db.close();
  mkdirSync(join(store, "files/skills/stale"), { recursive: true });
  writeFileSync(join(store, "files/skills/stale/SKILL.md"), "stale\n");
  mkdirSync(join(home, ".local/state/dotfiles/agents"), { recursive: true });
  writeFileSync(
    join(home, ".local/state/dotfiles/agents/user-store.lock.json"),
    JSON.stringify({ version: 1, skills: ["stale"] }),
  );

  syncUserStore(runtime(repoDir, home), "workstation", {
    appInstalled: () => true,
    afterEnqueue: () => markPublished(store),
  });

  assert.equal(existsSync(join(store, "files/skills/stale")), false);
  const [request] = requests(store);
  assert.ok(request);
  assert.deepEqual(readRequest(join(store, ".sync/path-sync-requests", request)).relPaths, [
    "skills/stale/SKILL.md",
  ]);

  const escape = join(home, ".agents/skills/demo");
  mkdirSync(escape, { recursive: true });
  writeFileSync(join(escape, "SKILL.md"), "---\nname: demo\n---\n");
  writeFileSync(join(root, "outside"), "nope\n");
  symlinkSync(join(root, "outside"), join(escape, "secret.txt"));
  writeFileSync(
    join(repoDir, "agents/skills/developer.json"),
    JSON.stringify({
      skills: [{ name: "demo", source: "https://example.com/demo" }],
    }),
  );
  assert.throws(
    () => syncUserStore(runtime(repoDir, home), "workstation", { appInstalled: () => true }),
    /escapes the skill root/,
  );
  assert.equal(existsSync(join(store, "files/skills/demo")), false);
});

test("rejects a symlinked plugin skill directory", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root, [{ name: "demo", source: "https://example.com/demo" }]);
  skillSource(home, "demo", "---\nname: demo\n---\n");
  pluginSkill(home);
  const target = join(root, "linked-skill");
  mkdirSync(target, { recursive: true });
  writeFileSync(join(target, "SKILL.md"), "---\nname: linked\n---\n");
  symlinkSync(target, join(home, ".cursor/plugins/local/example/skills/linked"));
  const store = storePath(home);
  seedIndex(store).close();

  assert.throws(
    () => syncUserStore(runtime(repoDir, home), "workstation", { appInstalled: () => true }),
    /plugin example skill linked cannot be copied/,
  );
  assert.equal(existsSync(join(store, "files/skills/demo")), false);
  assert.equal(existsSync(join(store, "files/skills/extra")), false);
  assert.equal(existsSync(join(store, "files/skills/linked")), false);
});

test("keeps an overlay skill's publication when this checkout does not own it", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root);
  writeFileSync(join(repoDir, "agents/plugins/developer.json"), '{"plugins":[]}');
  const other = join(root, "other");
  mkdirSync(other);
  const store = storePath(home);
  seedIndex(store).close();
  mkdirSync(join(store, "files/skills/kept"), { recursive: true });
  writeFileSync(join(store, "files/skills/kept/SKILL.md"), "kept\n");

  const publication = {
    digest: "abc",
    requestedAt: 10,
    paths: ["skills/kept/SKILL.md"],
  };

  mkdirSync(join(home, ".local/state/dotfiles/agents"), { recursive: true });
  writeFileSync(
    join(home, ".local/state/dotfiles/agents/user-store.lock.json"),
    JSON.stringify({
      version: 1,
      skills: ["kept"],
      publications: { kept: publication },
      overlays: { [realpathSync(other)]: ["kept"] },
    }),
  );

  syncUserStore(runtime(repoDir, home), "workstation", { appInstalled: () => true });

  const lock = readLock(join(home, ".local/state/dotfiles/agents/user-store.lock.json"));
  assert.deepEqual(lock.skills, ["kept"]);
  assert.deepEqual(lock.publications?.kept, publication);
  assert.equal(lock.deletions, undefined);
  assert.equal(readFileSync(join(store, "files/skills/kept/SKILL.md"), "utf8"), "kept\n");
  assert.deepEqual(requests(store), []);
});

test("tombstones a removed skill from its publication when the directory is already gone", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root);
  writeFileSync(join(repoDir, "agents/plugins/developer.json"), '{"plugins":[]}');
  const store = storePath(home);
  const db = seedIndex(store);

  for (const relPath of ["skills/gone/SKILL.md", "skills/gone/note.txt"]) {
    seedIndexFile(db, relPath, {
      content: "gone\n",
      state: "live",
      direction: "pushed",
      lastSyncedMs: 1,
    });
  }

  db.close();
  mkdirSync(join(home, ".local/state/dotfiles/agents"), { recursive: true });
  writeFileSync(
    join(home, ".local/state/dotfiles/agents/user-store.lock.json"),
    JSON.stringify({
      version: 1,
      skills: ["gone"],
      publications: {
        gone: {
          digest: "abc",
          requestedAt: 10,
          paths: ["skills/gone/note.txt", "skills/gone/SKILL.md"],
        },
      },
    }),
  );

  assert.throws(
    () =>
      syncUserStore(runtime(repoDir, home), "workstation", {
        appInstalled: () => true,
        publishTimeoutMs: 0,
      }),
    /not published yet/,
  );

  const [request] = requests(store);
  assert.ok(request);
  assert.deepEqual(readRequest(join(store, ".sync/path-sync-requests", request)).relPaths, [
    "skills/gone/SKILL.md",
    "skills/gone/note.txt",
  ]);

  const lock = readLock(join(home, ".local/state/dotfiles/agents/user-store.lock.json"));
  assert.deepEqual(lock.skills, []);
  assert.deepEqual(lock.deletions?.gone.paths, ["skills/gone/SKILL.md", "skills/gone/note.txt"]);
});

test("rejects a skill file over 100MB before writing the store", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root, [{ name: "demo", source: "https://example.com/demo" }]);
  writeFileSync(join(repoDir, "agents/plugins/developer.json"), '{"plugins":[]}');
  skillSource(home, "demo", "hello\n");
  const store = storePath(home);
  seedIndex(store).close();

  assert.throws(
    () =>
      syncUserStore(runtime(repoDir, home), "workstation", {
        appInstalled: () => true,
        maxFileBytes: 4,
      }),
    /exceeds 100MB/,
  );
  assert.equal(existsSync(join(store, "files/skills/demo")), false);
});

test("treats live pulled files matching the indexed digest as already published", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root, [{ name: "demo", source: "https://example.com/demo" }]);
  writeFileSync(join(repoDir, "agents/plugins/developer.json"), '{"plugins":[]}');
  skillSource(home, "demo", "---\nname: demo\n---\n");
  const store = storePath(home);
  const db = seedIndex(store);

  const skillDir = join(store, "files/skills/demo");
  mkdirSync(skillDir, { recursive: true });
  writeFileSync(join(skillDir, "SKILL.md"), "---\nname: demo\n---\n");
  writeFileSync(join(skillDir, "note.txt"), "note\n");
  writeFileSync(join(skillDir, "alias.txt"), "note\n");

  seedIndexFile(db, "skills/demo/SKILL.md", {
    content: "---\nname: demo\n---\n",
    state: "live",
    direction: "pulled",
    lastSyncedMs: 1,
  });
  seedIndexFile(db, "skills/demo/note.txt", {
    content: "note\n",
    state: "live",
    direction: "pulled",
    lastSyncedMs: 1,
  });
  seedIndexFile(db, "skills/demo/alias.txt", {
    content: "note\n",
    state: "live",
    direction: "pushed",
    lastSyncedMs: 1,
  });
  db.close();

  mkdirSync(join(home, ".local/state/dotfiles/agents"), { recursive: true });
  writeFileSync(
    join(home, ".local/state/dotfiles/agents/user-store.lock.json"),
    JSON.stringify({ version: 1, skills: ["demo"] }),
  );

  syncUserStore(runtime(repoDir, home), "workstation", {
    appInstalled: () => true,
    publishTimeoutMs: 0,
  });

  assert.deepEqual(requests(store), []);
});

test("enqueues only divergent paths and rejects conflict overwrites and stale tombstones", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root, [{ name: "demo", source: "https://example.com/demo" }]);
  writeFileSync(join(repoDir, "agents/plugins/developer.json"), '{"plugins":[]}');
  skillSource(home, "demo", "v2\n");
  const store = storePath(home);
  const db = seedIndex(store);

  const skillDir = join(store, "files/skills/demo");
  mkdirSync(skillDir, { recursive: true });
  writeFileSync(join(skillDir, "SKILL.md"), "v1\n");
  writeFileSync(join(skillDir, "note.txt"), "note\n");
  writeFileSync(join(skillDir, "alias.txt"), "note\n");

  seedIndexFile(db, "skills/demo/SKILL.md", {
    content: "v1\n",
    state: "live",
    direction: "pulled",
    lastSyncedMs: Date.now() + 10_000,
  });
  seedIndexFile(db, "skills/demo/note.txt", {
    content: "note\n",
    state: "live",
    direction: "pulled",
    lastSyncedMs: 1,
  });
  seedIndexFile(db, "skills/demo/alias.txt", {
    content: "note\n",
    state: "tombstoned",
    direction: "pushed",
    lastSyncedMs: Date.now() + 10_000,
  });
  db.close();

  mkdirSync(join(home, ".local/state/dotfiles/agents"), { recursive: true });
  writeFileSync(
    join(home, ".local/state/dotfiles/agents/user-store.lock.json"),
    JSON.stringify({ version: 1, skills: ["demo"] }),
  );

  assert.throws(
    () =>
      syncUserStore(runtime(repoDir, home), "workstation", {
        appInstalled: () => true,
        publishTimeoutMs: 0,
      }),
    /not published yet/,
  );

  const [request] = requests(store);
  assert.ok(request);
  assert.deepEqual(readRequest(join(store, ".sync/path-sync-requests", request)).relPaths, [
    "skills/demo/SKILL.md",
    "skills/demo/alias.txt",
  ]);

  rmSync(join(store, ".sync/path-sync-requests"), { recursive: true, force: true });
  assert.throws(
    () =>
      syncUserStore(runtime(repoDir, home), "workstation", {
        appInstalled: () => true,
        publishTimeoutMs: 0,
        afterEnqueue: () => {
          writeFileSync(join(skillDir, "SKILL.md"), "remote-conflict\n");
          const conflictDb = new DatabaseSync(join(store, ".sync/index.sqlite"));
          seedIndexFile(conflictDb, "skills/demo/SKILL.md", {
            content: "remote-conflict\n",
            state: "live",
            direction: "pulled",
            lastSyncedMs: Date.now() + 10_000,
          });
          seedIndexFile(conflictDb, "skills/demo/alias.txt", {
            content: "note\n",
            state: "live",
            direction: "pushed",
            lastSyncedMs: Date.now() + 10_000,
          });
          conflictDb.close();
        },
      }),
    /not published yet/,
  );
});

test("waits on pending deletes and accepts pulled tombstones once deletions flush", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root);
  writeFileSync(join(repoDir, "agents/plugins/developer.json"), '{"plugins":[]}');
  const store = storePath(home);
  const db = seedIndex(store);

  const skillDir = join(store, "files/skills/pulled-skill");
  mkdirSync(skillDir, { recursive: true });
  writeFileSync(join(skillDir, "SKILL.md"), "pulled\n");
  seedIndexFile(db, "skills/pulled-skill/SKILL.md", {
    content: "pulled\n",
    state: "live",
    direction: "pulled",
    lastSyncedMs: 1,
  });
  db.prepare(
    "INSERT INTO pending_deletes (rel_path, base_etag, requested_at_ms) VALUES ('skills/pulled-skill/SKILL.md', 'etag-1', 1)",
  ).run();
  db.close();

  mkdirSync(join(home, ".local/state/dotfiles/agents"), { recursive: true });
  writeFileSync(
    join(home, ".local/state/dotfiles/agents/user-store.lock.json"),
    JSON.stringify({ version: 1, skills: ["pulled-skill"] }),
  );

  assert.throws(
    () =>
      syncUserStore(runtime(repoDir, home), "workstation", {
        appInstalled: () => true,
        publishTimeoutMs: 0,
        afterEnqueue: () => {
          const updateDb = new DatabaseSync(join(store, ".sync/index.sqlite"));
          seedIndexFile(updateDb, "skills/pulled-skill/SKILL.md", {
            content: "pulled\n",
            state: "tombstoned",
            direction: "pulled",
            lastSyncedMs: Date.now() + 10_000,
          });
          updateDb.close();
        },
      }),
    /not published yet/,
  );

  const holdDb = new DatabaseSync(join(store, ".sync/index.sqlite"));
  holdDb.prepare("DELETE FROM pending_deletes").run();
  holdDb
    .prepare(
      "INSERT INTO reap_guard_held_deletes (rel_path, base_etag, requested_at_ms) VALUES ('skills/pulled-skill/SKILL.md', 'etag-1', 1)",
    )
    .run();
  holdDb.close();
  rmSync(join(store, ".sync/path-sync-requests"), { recursive: true, force: true });

  assert.throws(
    () =>
      syncUserStore(runtime(repoDir, home), "workstation", {
        appInstalled: () => true,
        publishTimeoutMs: 0,
      }),
    /not published yet/,
  );

  rmSync(join(store, ".sync/path-sync-requests"), { recursive: true, force: true });
  syncUserStore(runtime(repoDir, home), "workstation", {
    appInstalled: () => true,
    publishTimeoutMs: 0,
    afterEnqueue: () => markPublished(store),
  });

  rmSync(join(store, ".sync/path-sync-requests"), { recursive: true, force: true });
  syncUserStore(runtime(repoDir, home), "workstation", {
    appInstalled: () => true,
    publishTimeoutMs: 0,
  });

  assert.deepEqual(requests(store), []);
  const lock = readLock(join(home, ".local/state/dotfiles/agents/user-store.lock.json"));
  assert.deepEqual(lock.skills, []);
  assert.equal(lock.deletions, undefined);
});

test("does not settle a matching live pulled file while a delete is still pending", () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-user-store-"));
  directories.push(root);
  const home = join(root, "home");
  const repoDir = fixtureRepo(root, [{ name: "demo", source: "https://example.com/demo" }]);
  writeFileSync(join(repoDir, "agents/plugins/developer.json"), '{"plugins":[]}');
  skillSource(home, "demo", "demo\n");
  const store = storePath(home);
  const db = seedIndex(store);

  const skillDir = join(store, "files/skills/demo");
  mkdirSync(skillDir, { recursive: true });
  writeFileSync(join(skillDir, "SKILL.md"), "demo\n");
  writeFileSync(join(skillDir, "note.txt"), "note\n");
  writeFileSync(join(skillDir, "alias.txt"), "note\n");

  for (const [file, content] of [
    ["SKILL.md", "demo\n"],
    ["note.txt", "note\n"],
    ["alias.txt", "note\n"],
  ] as const) {
    seedIndexFile(db, `skills/demo/${file}`, {
      content,
      state: "live",
      direction: "pulled",
      lastSyncedMs: 1,
    });
  }

  db.prepare(
    "INSERT INTO pending_deletes (rel_path, base_etag, requested_at_ms) VALUES ('skills/demo/SKILL.md', 'etag-1', 1)",
  ).run();
  db.close();

  mkdirSync(join(home, ".local/state/dotfiles/agents"), { recursive: true });
  writeFileSync(
    join(home, ".local/state/dotfiles/agents/user-store.lock.json"),
    JSON.stringify({ version: 1, skills: ["demo"] }),
  );

  assert.throws(
    () =>
      syncUserStore(runtime(repoDir, home), "workstation", {
        appInstalled: () => true,
        publishTimeoutMs: 0,
      }),
    /not published yet/,
  );

  const [request] = requests(store);
  assert.ok(request);
  assert.deepEqual(readRequest(join(store, ".sync/path-sync-requests", request)).relPaths, [
    "skills/demo/SKILL.md",
  ]);
});
