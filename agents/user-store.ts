#!/usr/bin/env node

import { randomBytes, createHash } from "node:crypto";
import {
  cpSync,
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
  writeFileSync,
} from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { basename, isAbsolute, join, relative, resolve, sep } from "node:path";
import { Effect, Option, Schema } from "effect";

import { readProfileModel, requireProfile } from "../profiles/model.ts";
import { decodeOrThrow } from "./decode.ts";
import { directoryPublication } from "./directory-publication.ts";
import { marketplaceVersions } from "./grok-build.ts";
import { pluginRef, readLayeredPlugins, type Plugin } from "./plugins.ts";
import { readLayeredSkills } from "./skills/catalog.ts";
import {
  guardOverlay,
  managedLockLocation,
  readLockFile,
  readOverlayOwnership,
  withManagedLock,
  writeLockFile,
} from "./lock.ts";
import { createRuntime, resolveProfileName, writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";
import { runMain } from "../lib/program.ts";
import { errorMessage } from "../lib/diagnostics.ts";
import { isInside } from "../lib/paths.ts";

const STORE_ID = /^(?:t[1-9][0-9]*-)?u[1-9][0-9]*$/;
const SKILL_NAME = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;
const MAX_FILE_BYTES = 100 * 1024 * 1024;
const PUBLISH_TIMEOUT_MS = 180_000;
const PUBLISH_POLL_MS = 250;

const USAGE = "Usage: ./agents/user-store.ts [--profile PROFILE]";

const IndexRow = Schema.Struct({
  state: Schema.Literals(["live", "tombstoned"]),
  direction: Schema.Literals(["pulled", "pushed"]),
  last_synced_ms: Schema.NullOr(Schema.Finite),
  last_synced_sha: Schema.NullOr(Schema.String),
  size: Schema.NullOr(Schema.Finite),
});

const TableNameRow = Schema.Struct({
  name: Schema.String,
});

const Publication = Schema.Struct({
  digest: Schema.String,
  requestedAt: Schema.Finite,
  paths: Schema.Array(Schema.String),
});

const Deletion = Schema.Struct({
  requestedAt: Schema.Finite,
  paths: Schema.Array(Schema.String),
});

const UserStoreLock = Schema.Struct({
  version: Schema.Literal(1),
  skills: Schema.Array(Schema.String.check(Schema.isPattern(SKILL_NAME))),
  publications: Schema.optional(Schema.Record(Schema.String, Publication)),
  deletions: Schema.optional(Schema.Record(Schema.String, Deletion)),
});

type SkillSource = {
  name: string;
  directory: string;
  label: string;
  local: boolean;
};

type Limits = {
  appInstalled?: () => boolean;
  maxFileBytes?: number;
  publishTimeoutMs?: number;
  pollMs?: number;
  afterEnqueue?: () => void;
};

function desktopAppInstalled(): boolean {
  return process.platform === "darwin" && existsSync("/Applications/Grok Build.app");
}

function ignored(name: string): boolean {
  return (
    name === ".git" || name === ".DS_Store" || name === "node_modules" || name.startsWith(".cursor")
  );
}

function assertReal(path: string, label: string): void {
  if (existsSync(path) && lstatSync(path).isSymbolicLink()) {
    throw new Error(`${label} is a symlink`);
  }
}

function resolveUserStore(home: string): string {
  const root = join(home, ".grok", "agent-host-daemon", "cursor_agent_stores");

  if (!existsSync(root) || lstatSync(root).isSymbolicLink()) {
    throw new Error("Grok Build user store checkout is missing");
  }

  const matches = readdirSync(root, { withFileTypes: true }).filter(
    (entry) => entry.isDirectory() && !entry.isSymbolicLink() && STORE_ID.test(entry.name),
  );

  if (matches.length !== 1) {
    throw new Error(
      matches.length === 0
        ? "Grok Build user store checkout is missing"
        : `found ${matches.length} Grok Build user stores; refusing to choose`,
    );
  }

  const store = join(root, matches[0].name);
  assertReal(store, "Grok Build user store");
  assertReal(join(store, "files"), "Grok Build user store files");
  assertReal(join(store, "files", "skills"), "Grok Build user store skills");

  if (!existsSync(join(store, ".sync", "index.sqlite"))) {
    throw new Error("Grok Build user store index is missing");
  }

  return store;
}

function pluginRoot(home: string, plugin: Plugin): string | undefined {
  const directory = join(home, ".cursor", "plugins");
  const local = join(directory, "local", plugin.name);

  const installed =
    existsSync(join(local, "skills")) ||
    existsSync(join(local, ".cursor-plugin", "plugin.json")) ||
    existsSync(join(local, ".claude-plugin", "plugin.json")) ||
    existsSync(join(local, "plugin.json"));

  if (installed) {
    return local;
  }

  const versions = marketplaceVersions(directory, plugin).map((path) => ({
    path,
    mtime: statSync(path).mtimeMs,
  }));

  return versions.sort((a, b) => b.mtime - a.mtime)[0]?.path;
}

function collectSkills(home: string, repoDir: string, profileName: string): Array<SkillSource> {
  const profile = requireProfile(
    readProfileModel(join(repoDir, "chezmoi", ".chezmoidata", "profiles.json")),
    profileName,
  );

  const skills = readLayeredSkills(repoDir, profileName, profile.agentLayers);
  const plugins = readLayeredPlugins(repoDir, profileName, profile.agentLayers);
  const localPlugins = new Set(plugins.localNames ?? []);
  const sources: Array<SkillSource> = [];

  for (const skill of skills.skills) {
    const directory = join(home, ".agents", "skills", skill.name);

    if (!existsSync(join(directory, "SKILL.md")) || lstatSync(directory).isSymbolicLink()) {
      throw new Error(`manifest skill ${skill.name} is not installed`);
    }

    sources.push({
      name: skill.name,
      directory,
      label: `manifest ${skill.name}`,
      local: (skills.localNames ?? []).includes(skill.name),
    });
  }

  for (const plugin of plugins.plugins) {
    if (!plugin.harnesses.includes("grok-build")) {
      continue;
    }

    const root = pluginRoot(home, plugin);

    if (root === undefined) {
      throw new Error(`Grok Build plugin ${plugin.name} is not installed`);
    }

    const skillsDir = join(root, "skills");

    if (!existsSync(skillsDir)) {
      continue;
    }

    if (lstatSync(skillsDir).isSymbolicLink()) {
      throw new Error(`plugin ${plugin.name} skills directory is a symlink`);
    }

    for (const entry of readdirSync(skillsDir, { withFileTypes: true })) {
      if (entry.isSymbolicLink()) {
        throw new Error(`plugin ${plugin.name} skill ${entry.name} cannot be copied`);
      }

      if (!entry.isDirectory()) {
        continue;
      }

      if (!SKILL_NAME.test(entry.name)) {
        throw new Error(`plugin ${plugin.name} skill ${entry.name} cannot be copied`);
      }

      const directory = join(skillsDir, entry.name);

      if (!existsSync(join(directory, "SKILL.md"))) {
        continue;
      }

      sources.push({
        name: entry.name,
        directory,
        label: `plugin ${plugin.name}`,
        local: localPlugins.has(pluginRef(plugin)),
      });
    }
  }

  const byName = new Map<string, SkillSource>();

  for (const source of sources) {
    const existing = byName.get(source.name);

    if (existing !== undefined) {
      throw new Error(
        `skill ${source.name} is defined more than once (${existing.label} and ${source.label})`,
      );
    }

    byName.set(source.name, source);
  }

  return [...byName.values()];
}

function assertCopyable(root: string, dir: string, maxFileBytes: number, seen: Set<string>): void {
  const real = realpathSync(dir);

  if (seen.has(real)) {
    return;
  }

  seen.add(real);

  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (ignored(entry.name)) {
      continue;
    }

    const path = join(dir, entry.name);
    const stat = lstatSync(path);
    const rel = relative(root, path);

    if (stat.isSymbolicLink()) {
      let target: string;

      try {
        target = realpathSync(path);
      } catch {
        throw new Error(`dangling symlink in skill file ${rel}`);
      }

      if (!isInside(realpathSync(root), target)) {
        throw new Error(`symlink escapes the skill root: ${rel}`);
      }

      const targetStat = statSync(target);

      if (targetStat.isDirectory()) {
        assertCopyable(root, target, maxFileBytes, seen);
      } else if (!targetStat.isFile()) {
        throw new Error(`skill file cannot be copied: ${rel}`);
      }

      if (targetStat.size > maxFileBytes) {
        throw new Error(`skill file exceeds 100MB: ${rel}`);
      }

      continue;
    }

    if (stat.isDirectory()) {
      assertCopyable(root, path, maxFileBytes, seen);
      continue;
    }

    if (!stat.isFile()) {
      throw new Error(`skill file cannot be copied: ${rel}`);
    }

    if (stat.size > maxFileBytes) {
      throw new Error(`skill file exceeds 100MB: ${rel}`);
    }
  }
}

function snapshot(root: string): Array<[string, string]> {
  const files: Array<[string, string]> = [];

  const walk = (dir: string) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name);
      const rel = relative(root, path);

      if (entry.isSymbolicLink()) {
        throw new Error(`copied skill still contains a symlink: ${rel}`);
      }

      if (entry.isDirectory()) {
        walk(path);
        continue;
      }

      if (!entry.isFile()) {
        throw new Error(`copied skill contains a non-file: ${rel}`);
      }

      files.push([rel, createHash("sha256").update(readFileSync(path)).digest("hex")]);
    }
  };

  walk(root);
  files.sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0));

  return files;
}

function stageSkill(source: string, staging: string, maxFileBytes: number): string {
  assertCopyable(source, source, maxFileBytes, new Set());
  const dest = join(staging, "skill");
  cpSync(source, dest, {
    recursive: true,
    dereference: true,
    filter: (path) => path === source || !ignored(basename(path)),
  });
  snapshot(dest);

  return dest;
}

function readUserStoreLock(lockPath: string): typeof UserStoreLock.Type | undefined {
  const parsed = readLockFile(lockPath, "user store");

  if (parsed === undefined) {
    return undefined;
  }

  const decoded = decodeOrThrow(
    UserStoreLock,
    parsed,
    (detail) => `Invalid managed user store lock at ${lockPath}: ${detail}`,
  );

  if (new Set(decoded.skills).size !== decoded.skills.length) {
    throw new Error(`Invalid managed user store lock at ${lockPath}: skill names must be unique`);
  }

  return decoded;
}

function digestOf(root: string): string {
  return createHash("sha256")
    .update(JSON.stringify(snapshot(root)))
    .digest("hex");
}

function skillFiles(directory: string): Array<string> {
  const files: Array<string> = [];

  const walk = (dir: string) => {
    if (!existsSync(dir)) {
      return;
    }

    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name);

      if (entry.isDirectory()) {
        walk(path);
        continue;
      }

      if (entry.isFile()) {
        files.push(relative(directory, path));
      }
    }
  };

  walk(directory);

  return files.sort().map((file) => file.split(sep).join("/"));
}

type FileFingerprint = {
  sha256: string;
  size: number;
};

type IndexState = typeof IndexRow.Type;

type IndexSnapshot = {
  rows: Map<string, IndexState>;
  pendingDeletes: Set<string>;
};

type PendingExpectation =
  | {
      kind: "live";
      sha256: string;
      size: number;
    }
  | {
      kind: "delete";
    };

function pathPresent(path: string): boolean {
  try {
    lstatSync(path);

    return true;
  } catch {
    return false;
  }
}

function fingerprintFile(path: string): FileFingerprint | undefined {
  try {
    const stat = lstatSync(path);

    if (!stat.isFile()) {
      return undefined;
    }

    const content = readFileSync(path);

    return {
      sha256: createHash("sha256").update(content).digest("hex"),
      size: content.byteLength,
    };
  } catch {
    return undefined;
  }
}

function skillFingerprints(name: string, directory: string): Map<string, FileFingerprint> {
  const files = new Map<string, FileFingerprint>();

  for (const file of skillFiles(directory)) {
    const fingerprint = fingerprintFile(join(directory, file));

    if (fingerprint === undefined) {
      throw new Error(`staged skill file is unreadable: skills/${name}/${file}`);
    }

    files.set(`skills/${name}/${file}`, fingerprint);
  }

  return files;
}

function expectationFor(fingerprint: FileFingerprint | undefined): PendingExpectation {
  return fingerprint === undefined
    ? { kind: "delete" }
    : { kind: "live", sha256: fingerprint.sha256, size: fingerprint.size };
}

function readIndex(indexPath: string, relPaths: ReadonlyArray<string>): IndexSnapshot | undefined {
  try {
    const db = new DatabaseSync(indexPath, { readOnly: true });

    try {
      const statement = db.prepare(
        "SELECT state, direction, last_synced_ms, last_synced_sha, size FROM files WHERE rel_path = ?",
      );

      const rows = new Map<string, IndexState>();

      for (const relPath of relPaths) {
        const raw = statement.get(relPath);

        if (raw === undefined) {
          continue;
        }

        const decoded = Schema.decodeUnknownOption(IndexRow)(raw);

        if (Option.isNone(decoded)) {
          return undefined;
        }

        rows.set(relPath, decoded.value);
      }

      const tables = new Set(
        db
          .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ('pending_deletes', 'reap_guard_held_deletes')",
          )
          .all()
          .flatMap((entry) => {
            const decoded = Schema.decodeUnknownOption(TableNameRow)(entry);

            return Option.isSome(decoded) ? [decoded.value.name] : [];
          }),
      );

      const pendingDeletes = new Set<string>();

      if (tables.has("pending_deletes")) {
        const pendingStatement = db.prepare("SELECT 1 FROM pending_deletes WHERE rel_path = ?");

        for (const relPath of relPaths) {
          if (pendingStatement.get(relPath) !== undefined) {
            pendingDeletes.add(relPath);
          }
        }
      }

      if (tables.has("reap_guard_held_deletes")) {
        const heldStatement = db.prepare(
          "SELECT 1 FROM reap_guard_held_deletes WHERE rel_path = ?",
        );

        for (const relPath of relPaths) {
          if (heldStatement.get(relPath) !== undefined) {
            pendingDeletes.add(relPath);
          }
        }
      }

      return { rows, pendingDeletes };
    } finally {
      db.close();
    }
  } catch {
    return undefined;
  }
}

function settledPath(
  store: string,
  index: IndexSnapshot,
  relPath: string,
  expectation: PendingExpectation,
): boolean {
  if (index.pendingDeletes.has(relPath)) {
    return false;
  }

  const row = index.rows.get(relPath);
  const fullPath = join(store, "files", relPath);

  if (expectation.kind === "delete") {
    if (pathPresent(fullPath)) {
      return false;
    }

    if (row === undefined) {
      return true;
    }

    return row.state === "tombstoned" && row.last_synced_ms !== null && row.last_synced_ms > 0;
  }

  if (
    row === undefined ||
    row.state !== "live" ||
    row.last_synced_ms === null ||
    row.last_synced_ms <= 0 ||
    row.last_synced_sha !== expectation.sha256 ||
    row.size !== expectation.size
  ) {
    return false;
  }

  const disk = fingerprintFile(fullPath);

  return disk !== undefined && disk.sha256 === expectation.sha256 && disk.size === expectation.size;
}

function settled(
  store: string,
  indexPath: string,
  pending: ReadonlyMap<string, PendingExpectation>,
): boolean {
  const relPaths = [...pending.keys()];
  const index = readIndex(indexPath, relPaths);

  if (index === undefined) {
    return false;
  }

  return relPaths.every((relPath) => {
    const expectation = pending.get(relPath);

    return expectation !== undefined && settledPath(store, index, relPath, expectation);
  });
}

function sleep(ms: number): void {
  if (ms <= 0) {
    return;
  }

  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

function enqueue(store: string, relPaths: ReadonlyArray<string>): void {
  const directory = join(store, ".sync", "path-sync-requests");
  mkdirSync(directory, { recursive: true, mode: 0o700 });
  const id = randomBytes(16).toString("hex");
  const partial = join(directory, `${id}.json.partial`);
  writeFileSync(
    partial,
    JSON.stringify({ v: 1, id, relPaths: [...relPaths], createdAtMs: 0, kind: "push" }),
    { mode: 0o600 },
  );
  renameSync(partial, join(directory, `${id}.json`));
}

function waitUntilPublished(
  store: string,
  pending: ReadonlyMap<string, PendingExpectation>,
  timeoutMs: number,
  pollMs: number,
): void {
  if (pending.size === 0) {
    return;
  }

  const indexPath = join(store, ".sync", "index.sqlite");
  const deadline = Date.now() + timeoutMs;

  for (;;) {
    if (settled(store, indexPath, pending)) {
      return;
    }

    if (Date.now() >= deadline) {
      throw new Error("Grok Build user store skills are not published yet");
    }

    sleep(pollMs);
  }
}

function redact(store: string, cause: unknown): Error {
  return new Error(errorMessage(cause).split(basename(store)).join("u<id>"));
}

export function syncUserStore(runtime: Runtime, profileName: string, limits: Limits = {}): void {
  const home = runtime.env.HOME;

  if (!home || !isAbsolute(home)) {
    throw new Error("HOME must be an absolute path to sync the user store");
  }

  const repoDir = runtime.repoDir ?? resolve(import.meta.dirname, "..");

  const profile = requireProfile(
    readProfileModel(join(repoDir, "chezmoi", ".chezmoidata", "profiles.json")),
    profileName,
  );

  if (!profile.options["grok-build"]["sync-local-skills"]) {
    writeLine(runtime.stdout, "Grok Build local skill sync is off; leaving the user store alone");

    return;
  }

  if (!(limits.appInstalled ?? desktopAppInstalled)()) {
    throw new Error("Grok Build app is not installed; refusing to sync local skills");
  }

  const store = resolveUserStore(home);

  try {
    publish(runtime, home, repoDir, profileName, store, limits);
  } catch (error) {
    throw redact(store, error);
  }
}

function publish(
  runtime: Runtime,
  home: string,
  repoDir: string,
  profileName: string,
  store: string,
  limits: Limits,
): void {
  const maxFileBytes = limits.maxFileBytes ?? MAX_FILE_BYTES;
  const skillsDir = join(store, "files", "skills");
  mkdirSync(skillsDir, { recursive: true });
  const lockPath = managedLockLocation(runtime.env, "user-store");
  const stored = readUserStoreLock(lockPath);
  const owned = new Set(stored?.skills ?? []);
  const publication = directoryPublication(store, skillsDir);

  for (const name of owned) {
    publication.recover(name);
  }

  const sources = collectSkills(home, repoDir, profileName);
  const priorPublications = stored?.publications ?? {};

  const profile = requireProfile(
    readProfileModel(join(repoDir, "chezmoi", ".chezmoidata", "profiles.json")),
    profileName,
  );

  const layeredSkills = readLayeredSkills(repoDir, profileName, profile.agentLayers);
  const layeredPlugins = readLayeredPlugins(repoDir, profileName, profile.agentLayers);

  const overlay = guardOverlay(
    readOverlayOwnership(lockPath),
    repoDir,
    layeredSkills.localPath !== undefined || layeredPlugins.localPath !== undefined
      ? sources.filter((source) => source.local).map((source) => source.name)
      : undefined,
  );

  const desired = new Set(sources.map((source) => source.name));

  const kept = sources.filter((source) => {
    const dest = join(skillsDir, source.name);

    if (existsSync(dest) && !owned.has(source.name)) {
      writeLine(runtime.stdout, `Leaving ${source.name}; the lock file does not own it`);

      return false;
    }

    return true;
  });

  const stagingParent = join(home, ".local", "state", "dotfiles", "agents");
  mkdirSync(stagingParent, { recursive: true, mode: 0o700 });
  const staging = mkdtempSync(join(stagingParent, ".user-store-"));

  const plans: Array<{
    name: string;
    digest: string;
    current: Array<string>;
    fingerprints: Map<string, FileFingerprint>;
    paths: Array<string>;
    changed: boolean;
    staged: string;
  }> = [];

  const removals: Array<{
    name: string;
    dest: string;
    paths: Array<string>;
    requestedAt?: number;
  }> = [];

  try {
    const stagedSkills: Array<{ name: string; staged: string; dest: string }> = [];

    for (const source of kept) {
      stagedSkills.push({
        name: source.name,
        dest: join(skillsDir, source.name),
        staged: stageSkill(source.directory, mkdtempSync(join(staging, "skill-")), maxFileBytes),
      });
    }

    for (const source of stagedSkills) {
      const fingerprints = skillFingerprints(source.name, source.staged);
      const current = [...fingerprints.keys()];

      const remembered = [
        ...(priorPublications[source.name]?.paths ?? []),
        ...(stored?.deletions?.[source.name]?.paths ?? []),
      ];

      plans.push({
        name: source.name,
        digest: digestOf(source.staged),
        current,
        fingerprints,
        paths: [
          ...new Set([
            ...current,
            ...skillFiles(source.dest).map((file) => `skills/${source.name}/${file}`),
            ...remembered,
          ]),
        ].sort(),
        changed:
          !existsSync(source.dest) ||
          JSON.stringify(snapshot(source.dest)) !== JSON.stringify(snapshot(source.staged)),
        staged: source.staged,
      });
    }

    for (const name of owned) {
      if (desired.has(name) || overlay.kept.has(name)) {
        continue;
      }

      const dest = join(skillsDir, name);
      const prior = stored?.deletions?.[name];

      removals.push({
        name,
        dest,
        paths: [
          ...new Set([
            ...(prior?.paths ?? []),
            ...(priorPublications[name]?.paths ?? []),
            ...skillFiles(dest).map((file) => `skills/${name}/${file}`),
          ]),
        ].sort(),
        requestedAt: prior?.requestedAt,
      });
    }

    for (const [name, prior] of Object.entries(stored?.deletions ?? {})) {
      if (desired.has(name) || removals.some((removal) => removal.name === name)) {
        continue;
      }

      removals.push({
        name,
        dest: join(skillsDir, name),
        paths: [...prior.paths],
        requestedAt: prior.requestedAt,
      });
    }

    for (const plan of plans) {
      if (!plan.changed) {
        rmSync(plan.staged, { recursive: true, force: true });
        continue;
      }

      publication.publish(plan.name, plan.staged);
      writeLine(runtime.stdout, `Staged ${plan.name} into the Grok Build user store`);
    }

    for (const removal of removals) {
      if (!existsSync(removal.dest)) {
        continue;
      }

      rmSync(removal.dest, { recursive: true, force: true });
      writeLine(
        runtime.stdout,
        `Removed managed skill ${removal.name} from the Grok Build user store`,
      );
    }
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }

  const managed = [
    ...kept.map((source) => source.name),
    ...[...owned].filter((name) => !desired.has(name) && overlay.kept.has(name)),
  ].sort();

  const publications: Record<
    string,
    { digest: string; requestedAt: number; paths: Array<string> }
  > = {};

  const deletions: Record<string, { requestedAt: number; paths: Array<string> }> = {};

  const pending = new Map<string, PendingExpectation>();
  const now = Date.now();
  const indexPath = join(store, ".sync", "index.sqlite");

  const inspectedPaths = [
    ...new Set([
      ...plans.flatMap((plan) => plan.paths),
      ...removals.flatMap((removal) => removal.paths),
    ]),
  ];

  const initialIndex =
    inspectedPaths.length === 0 ? undefined : readIndex(indexPath, inspectedPaths);

  for (const plan of plans) {
    const previous = priorPublications[plan.name];
    const requestedAt = previous?.digest === plan.digest ? previous.requestedAt : now;
    const outstanding: Array<[string, PendingExpectation]> = [];

    for (const path of plan.paths) {
      const expectation = expectationFor(plan.fingerprints.get(path));

      if (initialIndex === undefined || !settledPath(store, initialIndex, path, expectation)) {
        outstanding.push([path, expectation]);
      }
    }

    publications[plan.name] = {
      digest: plan.digest,
      requestedAt,
      paths: outstanding.length === 0 ? plan.current : plan.paths,
    };

    for (const [path, expectation] of outstanding) {
      pending.set(path, expectation);
    }
  }

  for (const name of managed) {
    if (publications[name] !== undefined || !overlay.kept.has(name)) {
      continue;
    }

    const previous = priorPublications[name];

    if (previous === undefined) {
      continue;
    }

    publications[name] = {
      digest: previous.digest,
      requestedAt: previous.requestedAt,
      paths: [...previous.paths],
    };
  }

  for (const removal of removals) {
    const requestedAt = removal.requestedAt ?? now;
    const expectation: PendingExpectation = { kind: "delete" };

    const outstanding = removal.paths.filter(
      (path) => initialIndex === undefined || !settledPath(store, initialIndex, path, expectation),
    );

    if (outstanding.length === 0) {
      continue;
    }

    deletions[removal.name] = { requestedAt, paths: removal.paths };

    for (const path of outstanding) {
      pending.set(path, expectation);
    }
  }

  const lock = { version: 1 as const, skills: managed };

  const withPublications =
    Object.keys(publications).length === 0 ? lock : { ...lock, publications };

  const recorded =
    Object.keys(deletions).length === 0 ? withPublications : { ...withPublications, deletions };

  writeLockFile(
    lockPath,
    overlay.next === undefined ? recorded : { ...recorded, overlays: overlay.next },
  );

  if (pending.size > 0) {
    enqueue(store, [...pending.keys()].sort());
    limits.afterEnqueue?.();
    writeLine(runtime.stdout, `Asked the Grok Build app to publish ${pending.size} paths`);
    waitUntilPublished(
      store,
      pending,
      limits.publishTimeoutMs ?? PUBLISH_TIMEOUT_MS,
      limits.pollMs ?? PUBLISH_POLL_MS,
    );
    writeLine(runtime.stdout, "Grok Build user store skills are published");
  }
}

function parseArgs(
  args: ReadonlyArray<string>,
): { kind: "run"; profile?: string } | { kind: "help" } | { kind: "error"; message: string } {
  let profile: string | undefined;

  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index];

    if (arg === "--profile") {
      const value = args[index + 1];

      if (value === undefined || profile !== undefined) {
        return { kind: "error", message: USAGE };
      }

      profile = value;
      index += 1;
      continue;
    }

    if (arg === "--help" || arg === "-h") {
      return { kind: "help" };
    }

    return { kind: "error", message: `${USAGE}\nUnknown argument: ${arg}` };
  }

  return { kind: "run", profile };
}

export function main(args: ReadonlyArray<string>, runtime: Runtime = createRuntime()): number {
  const parsed = parseArgs(args);

  if (parsed.kind === "help") {
    writeLine(runtime.stdout, USAGE);

    return 0;
  }

  if (parsed.kind === "error") {
    writeLine(runtime.stderr, parsed.message);

    return 2;
  }

  try {
    return withManagedLock(runtime.env, "user-store", () => {
      const profile = resolveProfileName(runtime, import.meta.dirname, parsed.profile);
      syncUserStore(runtime, profile);

      return 0;
    });
  } catch (error) {
    writeLine(runtime.stderr, `User store sync failed: ${errorMessage(error)}`);

    return 1;
  }
}

const entrypoint = process.argv[1];

if (entrypoint !== undefined && resolve(entrypoint) === import.meta.filename) {
  runMain(
    Effect.sync(() => {
      process.exitCode = main(process.argv.slice(2));
    }),
  );
}
