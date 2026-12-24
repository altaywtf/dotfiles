import assert from "node:assert/strict";
import { mkdtemp, mkdir, writeFile, utimes, symlink, readFile, rm, access } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { execFileSync } from "node:child_process";
import { test } from "vite-plus/test";
import type { TestContext } from "vite-plus/test";
import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Effect, Layer } from "effect";
import { TestClock } from "effect/testing";
import { CommandError, CommandRunner } from "../lib/command.ts";
import { cacheCleanup, cacheCleanupTimeoutMs } from "./cache-cleanup.ts";

async function fixture(t: TestContext) {
  const home = await mkdtemp(join(tmpdir(), "cache-cleanup-"));
  t.onTestFinished(() => rm(home, { recursive: true, force: true }));
  const bin = join(home, "bin");
  await mkdir(bin);
  const previousPath = process.env.PATH;
  process.env.PATH = bin;
  const previousCodexHome = process.env.CODEX_HOME;
  process.env.CODEX_HOME = join(home, ".codex");
  t.onTestFinished(() => {
    process.env.PATH = previousPath;

    if (previousCodexHome === undefined) {
      delete process.env.CODEX_HOME;
    } else {
      process.env.CODEX_HOME = previousCodexHome;
    }
  });

  for (const name of ["xcrun", "pnpm", "docker", "mise", "pgrep"]) {
    await writeFile(join(bin, name), "fixture", { mode: 0o755 });
  }

  const file = async (relative: string, days: number) => {
    const path = join(home, relative);
    await mkdir(join(path, ".."), { recursive: true });
    await writeFile(path, "preserve unless eligible");
    const when = new Date(Date.now() - days * 86_400_000);
    await utimes(path, when, when);

    return path;
  };

  const calls: Array<Array<string>> = [];

  const run = (
    apply: boolean,
    options: {
      failure?: string;
      spawnFailure?: boolean;
      probeFailure?: boolean;
      miseVersion?: string;
      running?: ReadonlyArray<string>;
    } = {},
  ) =>
    Effect.runPromise(
      Effect.gen(function* () {
        const live = yield* CommandRunner;

        const runner = CommandRunner.of({
          run: (command, args = [], commandOptions) => {
            assert.equal(commandOptions?.cwd, home);
            assert.equal(commandOptions?.env?.HOME, home);
            calls.push([command, ...args]);

            if (command === options.failure) {
              return options.spawnFailure
                ? Effect.fail(new CommandError({ command, message: "fixture spawn failure" }))
                : Effect.succeed({ status: 1, stdout: "", stderr: "fixture exit failure" });
            }

            if (command === "pgrep") {
              return Effect.succeed({
                status: options.running?.some((path) => new RegExp(args[1] ?? "").test(path))
                  ? 0
                  : 1,
                stdout: "",
                stderr: "",
              });
            }

            if (command === "find" || command === "git") {
              return live.run(`/usr/bin/${command}`, args, commandOptions);
            }

            return Effect.succeed({
              status: options.probeFailure && (args[0] === "info" || args[0] === "--find") ? 1 : 0,
              stdout:
                command === "df"
                  ? "Filesystem 1024-blocks Used Available Capacity Mounted\nfixture 2000000 1000000 1000000 50% /\n"
                  : command === "mise" && args[0] === "--version"
                    ? `${options.miseVersion ?? "2026.10.9"} macos-arm64 (fixture)\n`
                    : "",
              stderr: "",
            });
          },
        });

        return yield* cacheCleanup(home, apply).pipe(Effect.provideService(CommandRunner, runner));
      }).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices))),
    );

  return { home, bin, file, calls, run };
}

test("cache ages match find day boundaries, dry-run preserves everything, and apply keeps exclusions", async (t) => {
  const f = await fixture(t);
  const old = await f.file("Library/Developer/Xcode/DerivedData/old\ncache", 32);
  const boundary = await f.file("Library/Developer/Xcode/DerivedData/boundary", 30.5);
  const recent = await f.file("Library/Developer/Xcode/DerivedData/recent", 1);
  const oldLog = await f.file("Library/Logs/CoreSimulator/old-log", 16);
  const boundaryLog = await f.file("Library/Logs/CoreSimulator/boundary", 14.5);

  const exclusions = await Promise.all([
    f.file("Library/Developer/Xcode/Archives/release.xcarchive", 100),
    f.file("Library/Developer/CoreSimulator/Devices/runtime", 100),
    f.file("projects/repo/source.ts", 100),
  ]);

  const dry = await f.run(false);
  assert.equal(dry.status, 0);
  assert.match(dry.stdout, /would remove 1 files/);
  await Promise.all(
    [old, oldLog, boundary, recent, boundaryLog, ...exclusions].map((path) => access(path)),
  );
  assert.ok(
    f.calls.every(
      (call) => !call.includes("-delete") && !call.includes("prune") && !call.includes("delete"),
    ),
  );
  const applied = await f.run(true);
  assert.equal(applied.status, 0);
  await assert.rejects(access(old), { code: "ENOENT" });
  await assert.rejects(access(oldLog), { code: "ENOENT" });
  await Promise.all([boundary, recent, boundaryLog, ...exclusions].map((path) => access(path)));
  assert.ok(
    f.calls.some((call) => call.join(" ") === "docker builder prune -f --filter until=168h"),
  );
  assert.ok(f.calls.some((call) => call.join(" ") === "xcrun simctl delete unavailable"));
  assert.ok(f.calls.some((call) => call.join(" ") === "pnpm store prune"));
  assert.ok(f.calls.some((call) => call.join(" ") === "mise prune --yes"));
  assert.ok(f.calls.every((call) => !["container", "image", "system"].includes(call[1] ?? "")));
});

test("cache roots and nested symlinks never cause deletion outside the selected cache", async (t) => {
  const f = await fixture(t);
  const outside = await f.file("outside/old", 100);
  const root = join(f.home, "Library/Developer/Xcode/DerivedData");
  await mkdir(join(root, ".."), { recursive: true });
  await symlink(join(f.home, "outside"), root);
  await f.file(".gradle/daemon/keep", 1);
  await symlink(join(f.home, "outside"), join(f.home, ".gradle/daemon/link"));
  assert.equal((await f.run(true)).status, 0);
  assert.equal(await readFile(outside, "utf8"), "preserve unless eligible");
});

for (const [failure, spawnFailure] of [
  ["find", false],
  ["find", true],
  ["pnpm", false],
] as const) {
  test(`a ${failure} ${spawnFailure ? "spawn" : "exit"} failure aggregates while later cleanup and disk accounting continue`, async (t) => {
    const f = await fixture(t);
    await f.file(".gradle/daemon/old", 20);
    const result = await f.run(true, { failure, spawnFailure });
    assert.equal(result.status, 1);
    const detail = spawnFailure ? "could not run: fixture spawn failure" : "fixture exit failure";
    assert.ok(result.failures.length > 0);

    for (const entry of result.failures) {
      assert.match(entry, new RegExp(`^${failure} .* exited 1$`));
      assert.ok(result.stdout.includes(`warning: ${entry}: ${detail}`));
    }

    assert.ok(f.calls.some((call) => call[0] === "docker" && call[1] === "builder"));
    assert.equal(f.calls.filter((call) => call[0] === "df").length, 2);
    assert.match(result.stdout, /done used=/);
  });
}

test("optional tool probes gate cleanup and missing tools are skipped", async (t) => {
  const f = await fixture(t);
  await rm(join(f.bin, "pnpm"));
  await rm(join(f.bin, "mise"));
  assert.equal((await f.run(true, { probeFailure: true })).status, 0);
  assert.ok(
    f.calls.every(
      (call) => call[0] !== "pnpm" && !call.includes("delete") && !call.includes("prune"),
    ),
  );
});

test("mise prune waits for a mise that keeps running versions", async (t) => {
  const f = await fixture(t);
  const result = await f.run(true, { miseVersion: "2026.10.8" });
  assert.equal(result.status, 0);
  assert.match(result.stdout, /skip mise prune/);
  assert.ok(f.calls.every((call) => call.join(" ") !== "mise prune --yes"));
});

test("one total budget cancels the active command and prevents subsequent cleanup", async (t) => {
  const f = await fixture(t);
  await f.file(".gradle/daemon/old", 20);
  let cancelled = false;
  const calls: Array<string> = [];

  const runner = CommandRunner.of({
    run: (command) => {
      calls.push(command);

      return command === "df"
        ? TestClock.adjust(10).pipe(
            Effect.as({ status: 0, stdout: "header\nfixture 2000000 1000000\n", stderr: "" }),
          )
        : TestClock.adjust(30).pipe(
            Effect.andThen(Effect.never),
            Effect.ensuring(
              Effect.sync(() => {
                cancelled = true;
              }),
            ),
          );
    },
  });

  const result = await Effect.runPromise(
    cacheCleanup(f.home, true, 40).pipe(
      Effect.provideService(CommandRunner, runner),
      Effect.provide(Layer.merge(nodeServices, TestClock.layer())),
    ),
  );

  assert.equal(cacheCleanupTimeoutMs, 30 * 60_000);
  assert.equal(result.status, 1);
  assert.match(result.stdout, /timed out after 40ms/);
  assert.ok(result.failures.includes("timed out after 40ms"));
  assert.equal(cancelled, true);
  assert.deepEqual(calls, ["df", "find"]);
});

test("codex retention honours day boundaries, keeps roots, locks, and root state", async (t) => {
  const f = await fixture(t);

  const expired = await Promise.all([
    f.file(".codex/archived_sessions/2026/01/02/rollout.jsonl", 31.5),
    f.file(".codex/sessions/2026/01/02/rollout.jsonl", 91.5),
    f.file(".codex/visualizations/2026/01/chart.html", 31.5),
    f.file(".codex/.tmp/scratch", 8.5),
  ]);

  const retained = await Promise.all([
    f.file(".codex/archived_sessions/2026/09/rollout.jsonl", 30.5),
    f.file(".codex/sessions/2026/08/rollout.jsonl", 90.5),
    f.file(".codex/visualizations/2026/09/chart.html", 30.5),
    f.file(".codex/.tmp/warm", 7.5),
    f.file(".codex/.tmp/curated-plugins.lock", 400),
  ]);

  const protectedState = await Promise.all([
    f.file(".codex/config.toml", 400),
    f.file(".codex/history.jsonl", 400),
    f.file(".codex/session_index.jsonl", 400),
    f.file(".codex/thread_history_1.sqlite", 400),
    f.file(".codex/memories/note.md", 400),
    f.file(".codex/skills/custom/SKILL.md", 400),
  ]);

  const dry = await f.run(false);
  assert.equal(dry.status, 0);
  await Promise.all([...expired, ...retained, ...protectedState].map((path) => access(path)));
  assert.equal((await f.run(true)).status, 0);

  for (const path of expired) {
    await assert.rejects(access(path), { code: "ENOENT" });
  }

  await Promise.all([...retained, ...protectedState].map((path) => access(path)));

  for (const root of ["archived_sessions", "sessions", "visualizations", ".tmp"]) {
    await access(join(f.home, ".codex", root));
  }
});

test("codex retention empties a session root without removing the root itself", async (t) => {
  const f = await fixture(t);
  const only = await f.file(".codex/archived_sessions/2026/01/02/rollout.jsonl", 100);
  assert.equal((await f.run(true)).status, 0);
  await assert.rejects(access(only), { code: "ENOENT" });
  await access(join(f.home, ".codex", "archived_sessions"));
  await assert.rejects(access(join(f.home, ".codex/archived_sessions/2026")), { code: "ENOENT" });
});

test("codex retention follows CODEX_HOME and leaves the default tree alone", async (t) => {
  const f = await fixture(t);
  process.env.CODEX_HOME = join(f.home, "codex-home");
  const configured = await f.file("codex-home/archived_sessions/2026/01/rollout.jsonl", 100);
  const untouched = await f.file(".codex/archived_sessions/2026/01/rollout.jsonl", 100);
  assert.equal((await f.run(true)).status, 0);
  await assert.rejects(access(configured), { code: "ENOENT" });
  await access(untouched);
});

for (const value of ["", "relative-codex"]) {
  test(`${value === "" ? "an empty" : "a relative"} CODEX_HOME falls back instead of pruning siblings`, async (t) => {
    const f = await fixture(t);
    process.env.CODEX_HOME = value;

    const siblings = await Promise.all([
      f.file("sessions/victim.jsonl", 400),
      f.file("visualizations/victim.html", 400),
      f.file(".tmp/victim", 400),
      f.file("archived_sessions/victim.jsonl", 400),
    ]);

    const fallback = await f.file(".codex/archived_sessions/2026/01/rollout.jsonl", 100);
    assert.equal((await f.run(true)).status, 0);
    await Promise.all(siblings.map((path) => access(path)));
    await assert.rejects(access(fallback), { code: "ENOENT" });
  });
}

test("idle tagged build output at checkout roots is swept; active, untagged, tracked, nested, and environment trees stay", async (t) => {
  const f = await fixture(t);
  const tag = "Signature: 8a477f597d28d172789f06886806bc55\n";

  const repo = async (relative: string) => {
    const path = join(f.home, relative);
    await mkdir(path, { recursive: true });
    execFileSync("/usr/bin/git", ["init", "-q", path]);
    await writeFile(join(path, ".gitignore"), "target/\n.venv/\n");

    return path;
  };

  const build = async (relative: string, days: number, tagged = true) => {
    const artifact = await f.file(`${relative}/debug/deps/libcrate.rlib`, days);

    if (tagged) {
      await writeFile(join(f.home, relative, "CACHEDIR.TAG"), tag);
    }

    const when = new Date(Date.now() - days * 86_400_000);

    for (const path of [
      `${relative}/CACHEDIR.TAG`,
      `${relative}/debug/deps`,
      `${relative}/debug`,
      relative,
    ]) {
      await utimes(join(f.home, path), when, when).catch(() => undefined);
    }

    return artifact;
  };

  await repo(".claude/worktrees/pnpm/review");
  await repo("projects/org/active");
  await repo("projects/org/untagged");
  await mkdir(join(f.home, "projects/org/tracked"), { recursive: true });
  execFileSync("/usr/bin/git", ["init", "-q", join(f.home, "projects/org/tracked")]);
  const idle = await build(".claude/worktrees/pnpm/review/target", 10);
  await repo("projects/org/python");
  await repo("projects/org/nested");

  const kept = await Promise.all([
    build("projects/org/active/target", 1),
    build("projects/org/python/.venv", 10),
    build("projects/org/nested/Tuist/target", 10),
    build("projects/org/untagged/target", 10, false),
    build("projects/org/tracked/target", 10),
  ]);

  const dry = await f.run(false);
  assert.equal(dry.status, 0);
  assert.match(dry.stdout, /idle for 3 days: .*review\/target\n/);
  await Promise.all([idle, ...kept].map((path) => access(path)));
  assert.equal((await f.run(true)).status, 0);
  await assert.rejects(access(join(f.home, ".claude/worktrees/pnpm/review/target")), {
    code: "ENOENT",
  });
  await access(join(f.home, ".claude/worktrees/pnpm/review/.gitignore"));
  await Promise.all(kept.map((path) => access(path)));
});

const install = async (path: string, days: number, directory = false) => {
  await mkdir(directory ? path : join(path, ".."), { recursive: true });

  if (directory) {
    await writeFile(join(path, "server"), "fixture");
  } else {
    await writeFile(path, "fixture");
  }

  const when = new Date(Date.now() - days * 86_400_000);
  await utimes(path, when, when);
};

const present = (path: string) =>
  access(path).then(
    () => true,
    () => false,
  );

test("superseded Claude remote installs go, keeping the newest and any still running", async (t) => {
  const { home, run } = await fixture(t);
  const cli = join(home, ".claude/remote/ccd-cli");
  const srv = join(home, ".claude/remote/srv");
  await install(join(cli, "2.1.304-old"), 20);
  await install(join(cli, "2.1.309 (running)"), 10);
  await install(join(cli, "2.1.317-new"), 0);
  await install(join(srv, "old"), 20, true);
  await install(join(srv, "new"), 0, true);
  const running = [join(cli, "2.1.309 (running)")];

  await run(false, { running });
  assert.equal(await present(join(cli, "2.1.304-old")), true);
  assert.equal(await present(join(srv, "old")), true);

  await run(true, { running });
  assert.deepEqual(
    await Promise.all(
      ["2.1.304-old", "2.1.309 (running)", "2.1.317-new"].map((name) => present(join(cli, name))),
    ),
    [false, true, true],
  );
  assert.deepEqual(await Promise.all(["old", "new"].map((name) => present(join(srv, name)))), [
    false,
    true,
  ]);
});

test("a Claude remote install whose running state is unknown stays", async (t) => {
  const { home, run } = await fixture(t);
  const cli = join(home, ".claude/remote/ccd-cli");
  await mkdir(cli, { recursive: true });

  for (const [name, days] of [
    ["old", 20],
    ["new", 0],
  ] as const) {
    await writeFile(join(cli, name), "fixture");
    const when = new Date(Date.now() - days * 86_400_000);
    await utimes(join(cli, name), when, when);
  }

  const result = await run(true, { failure: "pgrep", spawnFailure: true });
  await access(join(cli, "old"));
  assert.equal(result.status, 1);
});

test("a symlinked Claude remote directory is never followed", async (t) => {
  const { home, run } = await fixture(t);
  const outside = join(home, "outside");
  await mkdir(outside, { recursive: true });

  for (const [name, days] of [
    ["old", 20],
    ["new", 0],
  ] as const) {
    await writeFile(join(outside, name), "fixture");
    const when = new Date(Date.now() - days * 86_400_000);
    await utimes(join(outside, name), when, when);
  }

  await mkdir(join(home, ".claude/remote"), { recursive: true });
  await symlink(outside, join(home, ".claude/remote/ccd-cli"));
  await run(true);
  await access(join(outside, "old"));
});
