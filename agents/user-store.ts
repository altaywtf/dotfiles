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
import { pluginRef, readLayeredPlugins } from "./plugins.ts";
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

const STORE_ID = /^(?:t[1-9][0-9]*-)?u[1-9][0-9]*$/;
const SKILL_NAME = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;
const MAX_FILE_BYTES = 100 * 1024 * 1024;
const PUBLISH_TIMEOUT_MS = 180_000;
const PUBLISH_POLL_MS = 250;

const USAGE = "Usage: ./agents/user-store.ts [--profile PROFILE]";

const IndexRow = Schema.Struct({
  state: Schema.String,
  direction: Schema.String,
  last_synced_ms: Schema.NullOr(Schema.Finite),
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

function newestCachedPlugin(home: string, name: string): string | undefined {
  const cache = join(home, ".cursor", "plugins", "cache");

  if (!existsSync(cache)) {
    return undefined;
  }

  const versions: Array<{ path: string; mtime: number }> = [];

  for (const market of readdirSync(cache, { withFileTypes: true })) {
    if (!market.isDirectory() || market.isSymbolicLink()) {
      continue;
    }

    const pluginDir = join(cache, market.name, name);

    if (!existsSync(pluginDir) || lstatSync(pluginDir).isSymbolicLink()) {
      continue;
    }

    for (const version of readdirSync(pluginDir, { withFileTypes: true })) {
      if (!version.isDirectory() || version.isSymbolicLink()) {
        continue;
      }

      const path = join(pluginDir, version.name);

      if (existsSync(join(path, ".cache-complete"))) {
        versions.push({ path, mtime: statSync(path).mtimeMs });
      }
    }
  }

  versions.sort((left, right) => right.mtime - left.mtime);

  return versions[0]?.path;
}

function pluginRoot(home: string, name: string): string | undefined {
  const local = join(home, ".cursor", "plugins", "local", name);

  const installed =
    existsSync(join(local, "skills")) ||
    existsSync(join(local, ".cursor-plugin", "plugin.json")) ||
    existsSync(join(local, ".claude-plugin", "plugin.json")) ||
    existsSync(join(local, "plugin.json"));

  return installed ? local : newestCachedPlugin(home, name);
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

    const root = pluginRoot(home, plugin.name);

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

      const offset = relative(realpathSync(root), target);

      if (offset.startsWith("..") || isAbsolute(offset)) {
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

type IndexState = { state: string; direction: string; last_synced_ms: number | null };

function readIndex(
  indexPath: string,
  relPaths: ReadonlyArray<string>,
): Map<string, IndexState> | undefined {
  try {
    const db = new DatabaseSync(indexPath, { readOnly: true });

    try {
      const statement = db.prepare(
        "SELECT state, direction, last_synced_ms FROM files WHERE rel_path = ?",
      );

      const rows = new Map<string, IndexState>();

      for (const relPath of relPaths) {
        const decoded = Schema.decodeUnknownOption(IndexRow)(statement.get(relPath));

        if (Option.isSome(decoded)) {
          rows.set(relPath, decoded.value);
        }
      }

      return rows;
    } finally {
      db.close();
    }
  } catch {
    return undefined;
  }
}

function settled(store: string, indexPath: string, pending: ReadonlyMap<string, number>): boolean {
  const relPaths = [...pending.keys()];
  const rows = readIndex(indexPath, relPaths);

  if (rows === undefined) {
    return false;
  }

  return relPaths.every((relPath) => {
    const requestedAt = pending.get(relPath);
    const row = rows.get(relPath);
    const onDisk = existsSync(join(store, "files", relPath));

    if (requestedAt === undefined) {
      return false;
    }

    if (row === undefined) {
      return !onDisk;
    }

    const fresh = row.last_synced_ms !== null && row.last_synced_ms >= requestedAt;
    const state = onDisk ? "live" : "tombstoned";

    return fresh && row.state === state && row.direction === "pushed";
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
  pending: ReadonlyMap<string, number>,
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

function redact(store: string, error: unknown): Error {
  return new Error(errorMessage(error).split(basename(store)).join("u<id>"));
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
  const sources = collectSkills(home, repoDir, profileName);
  const maxFileBytes = limits.maxFileBytes ?? MAX_FILE_BYTES;
  const skillsDir = join(store, "files", "skills");
  mkdirSync(skillsDir, { recursive: true });
  const lockPath = managedLockLocation(runtime.env, "user-store");
  const stored = readUserStoreLock(lockPath);
  const owned = new Set(stored?.skills ?? []);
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
    paths: Array<string>;
    changed: boolean;
    staged: string;
    dest: string;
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
      const current = skillFiles(source.staged).map((file) => `skills/${source.name}/${file}`);

      const remembered = [
        ...(priorPublications[source.name]?.paths ?? []),
        ...(stored?.deletions?.[source.name]?.paths ?? []),
      ];

      plans.push({
        name: source.name,
        digest: digestOf(source.staged),
        current,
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
        dest: source.dest,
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

      rmSync(plan.dest, { recursive: true, force: true });
      renameSync(plan.staged, plan.dest);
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

  const pending = new Map<string, number>();
  const now = Date.now();
  const indexPath = join(store, ".sync", "index.sqlite");

  for (const plan of plans) {
    const previous = priorPublications[plan.name];
    const requestedAt = previous?.digest === plan.digest ? previous.requestedAt : now;

    const outstanding = plan.paths.filter(
      (path) => !settled(store, indexPath, new Map([[path, requestedAt]])),
    );

    publications[plan.name] = {
      digest: plan.digest,
      requestedAt,
      paths: outstanding.length === 0 ? plan.current : plan.paths,
    };

    for (const path of outstanding) {
      pending.set(path, requestedAt);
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

    const outstanding = removal.paths.filter(
      (path) => !settled(store, indexPath, new Map([[path, requestedAt]])),
    );

    if (outstanding.length === 0) {
      continue;
    }

    deletions[removal.name] = { requestedAt, paths: removal.paths };

    for (const path of outstanding) {
      pending.set(path, requestedAt);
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
