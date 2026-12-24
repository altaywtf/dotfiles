import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { Match } from "effect";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test, vi } from "vite-plus/test";
import type { TestContext } from "vite-plus/test";
import { acquireCheckoutLock, converge, syncCheckout } from "./converge.ts";

function git(cwd: string, ...args: Array<string>) {
  const result = spawnSync(
    "git",
    ["-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", ...args],
    {
      cwd,
      encoding: "utf8",
      env: {
        ...process.env,
        GIT_AUTHOR_NAME: "Fixture",
        GIT_AUTHOR_EMAIL: "fixture@example.com",
        GIT_COMMITTER_NAME: "Fixture",
        GIT_COMMITTER_EMAIL: "fixture@example.com",
      },
    },
  );

  assert.equal(result.status, 0, result.stderr);

  return result.stdout.trim();
}

function fixture(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-converge."));
  t.onTestFinished(() => rmSync(root, { recursive: true, force: true }));
  const upstream = join(root, "upstream");
  const repo = join(root, "checkout");
  mkdirSync(upstream);
  git(upstream, "init", "-b", "main");
  writeFileSync(join(upstream, "policy"), "first\n");
  git(upstream, "add", ".");
  git(upstream, "commit", "-m", "first");
  git(root, "clone", upstream, repo);

  const advance = () => {
    writeFileSync(join(upstream, "policy"), "second\n");
    git(upstream, "commit", "-am", "second");

    return git(upstream, "rev-parse", "HEAD");
  };

  return { root, repo, upstream, advance };
}

function withWarnings(action: () => void): Array<Array<unknown>> {
  const warnings: Array<Array<unknown>> = [];

  const stderr = vi
    .spyOn(process.stderr, "write")
    .mockImplementation((chunk: string | Uint8Array) => {
      warnings.push([String(chunk)]);

      return true;
    });

  try {
    action();
  } finally {
    stderr.mockRestore();
  }

  return warnings;
}

function publishBootstrap(t: TestContext, f: ReturnType<typeof fixture>, script: string) {
  const bin = join(f.root, "bin");
  mkdirSync(bin);
  writeFileSync(join(bin, "mise"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
  writeFileSync(join(f.repo, "dotfiles"), `#!/bin/sh\n${script}\n`, { mode: 0o755 });
  git(f.repo, "add", "dotfiles");
  git(f.repo, "commit", "-m", "bootstrap");
  git(f.upstream, "config", "receive.denyCurrentBranch", "updateInstead");
  git(f.repo, "push", "origin", "main", "main:verified");
  const previousPath = process.env.PATH;
  process.env.PATH = `${bin}:${previousPath}`;
  t.onTestFinished(() => {
    process.env.PATH = previousPath;
  });
}

test("clean default checkout advances and repeat convergence preserves the revision", (t) => {
  const { repo, advance } = fixture(t);
  const next = advance();
  assert.equal(syncCheckout(repo), next);
  assert.equal(readFileSync(join(repo, "policy"), "utf8"), "second\n");
  assert.equal(syncCheckout(repo), next);
});

for (const state of ["dirty", "untracked", "branch", "detached", "ahead", "diverged", "rebase"]) {
  test(`preserves ${state} work without updating the checkout`, (t) => {
    const { repo, advance } = fixture(t);

    if (state !== "ahead") {
      advance();
    }

    if (state === "dirty") {
      writeFileSync(join(repo, "policy"), "local\n");
    }

    if (state === "untracked") {
      writeFileSync(join(repo, "notes"), "keep\n");
    }

    if (state === "branch") {
      git(repo, "checkout", "-b", "feature");
    }

    if (state === "detached") {
      git(repo, "checkout", "--detach");
    }

    if (state === "ahead" || state === "diverged") {
      writeFileSync(join(repo, "policy"), "local\n");
      git(repo, "commit", "-am", "local work");
    }

    if (state === "rebase") {
      mkdirSync(join(repo, ".git/rebase-merge"));
    }

    const before = git(repo, "rev-parse", "HEAD");
    const content = readFileSync(join(repo, "policy"), "utf8");
    assert.throws(() => syncCheckout(repo));
    assert.equal(git(repo, "rev-parse", "HEAD"), before);
    assert.equal(readFileSync(join(repo, "policy"), "utf8"), content);

    if (state === "untracked") {
      assert.equal(readFileSync(join(repo, "notes"), "utf8"), "keep\n");
    }
  });
}

test("local work in the dotfiles checkout skips convergence with a warning", (t) => {
  const { repo, upstream, advance } = fixture(t);
  advance();
  git(upstream, "branch", "verified");
  writeFileSync(join(repo, "policy"), "local\n");
  git(repo, "commit", "-am", "local work");
  const before = git(repo, "rev-parse", "HEAD");
  const warnings = withWarnings(() => converge(repo, {}, join(repo, "no-home")));
  assert.match(String(warnings[0]?.[0]), /not on origin\/verified; convergence skipped/);
  assert.equal(git(repo, "rev-parse", "HEAD"), before);
  assert.equal(existsSync(join(repo, ".git/dotfiles-converge.lock")), false);
});

test("convergence stops at the last verified commit until checks pass on a newer one", (t) => {
  const f = fixture(t);
  const { repo, upstream, advance } = f;
  publishBootstrap(t, f, 'cat policy > "$(git rev-parse --git-dir)/applied"');
  const applied = () => readFileSync(join(repo, ".git/applied"), "utf8");
  const verified = git(repo, "rev-parse", "HEAD");
  const next = advance();
  const home = join(repo, "no-home");

  converge(repo, {}, home);
  assert.equal(git(repo, "rev-parse", "HEAD"), verified);
  assert.equal(applied(), "first\n");

  git(upstream, "branch", "-f", "verified", next);
  converge(repo, {}, home);
  assert.equal(git(repo, "rev-parse", "HEAD"), next);
  assert.equal(applied(), "second\n");
});

test("a checkout already on an unverified commit is not applied", (t) => {
  const f = fixture(t);
  const { repo, advance } = f;
  publishBootstrap(t, f, 'touch "$(git rev-parse --git-dir)/applied"');
  const next = advance();
  git(repo, "pull", "--ff-only");
  const warnings = withWarnings(() => converge(repo, {}, join(repo, "no-home")));
  assert.match(String(warnings[0]?.[0]), /not on origin\/verified; convergence skipped/);
  assert.equal(git(repo, "rev-parse", "HEAD"), next);
  assert.equal(existsSync(join(repo, ".git/applied")), false);
});

test("a missing verified branch fails instead of following main", (t) => {
  const { repo, advance } = fixture(t);
  const before = git(repo, "rev-parse", "HEAD");
  advance();
  withWarnings(() =>
    assert.throws(() => converge(repo, { sleep: () => {} }, join(repo, "no-home")), /verified/),
  );
  assert.equal(git(repo, "rev-parse", "HEAD"), before);
});

test("failed fetch preserves the checkout and a held lock prevents a second updater", (t) => {
  const { repo, upstream } = fixture(t);
  const before = git(repo, "rev-parse", "HEAD");
  rmSync(upstream, { recursive: true });
  const slept: Array<number> = [];
  withWarnings(() =>
    assert.throws(() => syncCheckout(repo, { sleep: (ms) => void slept.push(ms) })),
  );
  assert.deepEqual(slept, [5000, 20_000]);
  assert.equal(git(repo, "rev-parse", "HEAD"), before);
  const lock = join(repo, ".git/dotfiles-converge.lock");
  mkdirSync(lock);
  assert.throws(
    () => converge(repo, { waitMs: 0, log: () => {} }, join(repo, "no-home")),
    /lock unavailable/,
  );
  assert.ok(existsSync(lock));
});

test("a fetch that fails transiently is retried and the checkout advances", (t) => {
  const { root, repo, upstream, advance } = fixture(t);
  const next = advance();
  const away = join(root, "away");
  renameSync(upstream, away);
  withWarnings(() => syncCheckout(repo, { sleep: () => renameSync(away, upstream) }));
  assert.equal(git(repo, "rev-parse", "HEAD"), next);
});

test("a stale checkout lock is reclaimed and a live one is awaited with backoff", (t) => {
  const { repo } = fixture(t);
  const lock = join(repo, ".git/dotfiles-converge.lock");
  mkdirSync(lock);
  writeFileSync(
    join(lock, "owner.json"),
    `${JSON.stringify({ pid: 4_000_000, bootTime: Date.now() })}\n`,
  );
  const release = acquireCheckoutLock(repo, { processAlive: () => false, log: () => {} });
  assert.equal(JSON.parse(readFileSync(join(lock, "owner.json"), "utf8")).pid, process.pid);
  release();
  assert.equal(existsSync(lock), false);
  mkdirSync(lock);
  writeFileSync(join(lock, "owner.json"), `${JSON.stringify({ pid: 1234, bootTime: 0 })}\n`);
  let time = 0;
  const slept: Array<number> = [];

  const waited = acquireCheckoutLock(repo, {
    now: () => time,
    uptimeMs: () => time,
    processAlive: () => true,
    log: () => {},
    sleep: (ms) => {
      slept.push(ms);
      time += ms;

      if (time >= 30_000) {
        rmSync(lock, { recursive: true, force: true });
      }
    },
  });

  assert.deepEqual(slept, [5000, 10_000, 20_000]);
  waited();
  assert.equal(existsSync(lock), false);
});

test("bootstrap failure preserves exit status and releases the lock", (t) => {
  const f = fixture(t);
  const { repo } = f;
  publishBootstrap(t, f, "exit 23");
  assert.throws(() => converge(repo, {}, join(repo, "no-home")), { exitCode: 23 });
  assert.equal(existsSync(join(repo, ".git/dotfiles-converge.lock")), false);
});

for (const state of ["clean", "dirty", "unreachable"] as const) {
  const outcome = Match.value(state).pipe(
    Match.when("clean", () => "advances before maintenance"),
    Match.when("dirty", () => "with local work is kept with a warning and convergence succeeds"),
    Match.when("unreachable", () => "that cannot fetch fails after maintenance"),
    Match.exhaustive,
  );

  test(`agent source checkout ${outcome}`, (t) => {
    const f = fixture(t);
    const { root, repo } = f;
    publishBootstrap(t, f, 'cat "$RULES" > "$RENDERED"');
    const rules = fixture(t);
    const home = join(root, "home");
    mkdirSync(join(home, ".config/dotfiles"), { recursive: true });
    symlinkSync(join(rules.repo, "policy"), join(home, ".config/dotfiles/codex.rules"));
    writeFileSync(join(home, ".config/dotfiles/agent-source"), `${rules.repo}\n`, { mode: 0o600 });
    chmodSync(join(rules.repo, "policy"), 0o600);
    const next = rules.advance();

    if (state === "dirty") {
      writeFileSync(join(rules.repo, "notes"), "keep\n");
    }

    if (state === "unreachable") {
      rmSync(rules.upstream, { recursive: true });
    }

    const before = git(rules.repo, "rev-parse", "HEAD");
    const rendered = join(root, "AGENTS.md");
    const previous = { RULES: process.env.RULES, RENDERED: process.env.RENDERED };
    Object.assign(process.env, {
      RULES: join(home, ".config/dotfiles/codex.rules"),
      RENDERED: rendered,
    });
    const umask = process.umask(0o022);
    t.onTestFinished(() => {
      process.umask(umask);

      for (const [key, value] of Object.entries(previous)) {
        if (value === undefined) {
          delete process.env[key];
        } else {
          process.env[key] = value;
        }
      }
    });

    if (state === "unreachable") {
      withWarnings(() =>
        assert.throws(
          () => converge(repo, { sleep: () => {} }, home),
          /agent source checkouts not updated/,
        ),
      );
      assert.equal(git(rules.repo, "rev-parse", "HEAD"), before);
      assert.equal(readFileSync(rendered, "utf8"), "first\n");
    } else if (state === "dirty") {
      const warnings = withWarnings(() => converge(repo, {}, home));
      assert.match(String(warnings[0]?.[0]), /local changes/);
      assert.equal(git(rules.repo, "rev-parse", "HEAD"), before);
      assert.equal(readFileSync(join(rules.repo, "notes"), "utf8"), "keep\n");
      assert.equal(readFileSync(rendered, "utf8"), "first\n");
    } else {
      converge(repo, {}, home);
      assert.equal(git(rules.repo, "rev-parse", "HEAD"), next);
      assert.equal(readFileSync(rendered, "utf8"), "second\n");
    }

    assert.equal(statSync(join(rules.repo, "policy")).mode & 0o777, 0o600);
  });
}

function runInstall(t: TestContext, args: Array<string>, failure = false) {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-install."));
  t.onTestFinished(() => rmSync(root, { recursive: true, force: true }));
  const source = resolve(import.meta.dirname, "..");
  const log = join(root, "steps");
  mkdirSync(join(root, ".config/dotfiles"), { recursive: true });
  writeFileSync(join(root, ".config/dotfiles/profile"), "devbox personal\n", { mode: 0o600 });
  const bin = join(root, "bin");
  mkdirSync(bin);
  mkdirSync(join(root, "profiles"), { recursive: true });
  writeFileSync(
    join(root, "profiles/profiles.json"),
    readFileSync(join(source, "profiles/profiles.json")),
  );

  function stub(path: string, name: string) {
    mkdirSync(resolve(path, ".."), { recursive: true });
    writeFileSync(
      path,
      `#!/bin/sh\nprintf '%s %s\\n' '${name}' "$*" >> "$TEST_LOG"\nexit ${failure && name === "apply-dotfiles.ts" ? 19 : 0}\n`,
      { mode: 0o755 },
    );
  }

  stub(join(root, "homebrew/brew-bundle.ts"), "brew-bundle.ts");

  for (const name of [
    "apply-dotfiles.ts",
    "install-oh-my-zsh.ts",
    "trust-agent-worktrees.ts",
    "install-gh-extensions.ts",
    "configure-codex.ts",
  ]) {
    stub(join(root, "bootstrap", name), name);
  }

  stub(join(root, "agents/sync.ts"), "sync.ts");

  stub(join(bin, "mise"), "mise");

  const result = spawnSync(process.execPath, [join(source, "bootstrap/install.ts"), ...args], {
    encoding: "utf8",
    env: {
      ...process.env,
      HOME: root,
      DOTFILES_INSTALL_REPO_ROOT: root,
      TEST_LOG: log,
      PATH: `${bin}:${process.env.PATH}`,
    },
  });

  return { status: result.status, stderr: result.stderr, steps: readFileSync(log, "utf8") };
}

for (const failure of [false, true]) {
  test(`maintenance reuses profile setup with saved logins preserved${failure ? " and stops on failure" : ""}`, (t) => {
    const { status, stderr, steps } = runInstall(
      t,
      ["--profile", "devbox personal", "--maintenance"],
      failure,
    );

    assert.equal(status, failure ? 19 : 0, stderr);

    if (process.platform === "darwin") {
      assert.match(steps, /^brew-bundle.ts --maintenance devbox personal$/m);
    } else {
      assert.doesNotMatch(steps, /brew-bundle/);
    }

    assert.doesNotMatch(steps, /--retire-auth/);

    if (failure) {
      assert.doesNotMatch(steps, /install-runtimes|mise|sync.ts|configure-codex/);
    } else {
      assert.match(steps, /^mise install$/m);
      assert.match(steps, /^mise run dotfiles:runtime-packages$/m);
      assert.match(steps, /^sync.ts --profile devbox personal --update$/m);
    }
  });
}

test("converge.ts and its transitive runtime imports use only Node built-ins", () => {
  const entry = resolve(import.meta.dirname, "converge.ts");
  const seen = new Set<string>();
  const queue = [entry];

  const importPattern =
    /(?:^|\n)\s*(?:import|export)\s+(?!type\b)[\s\S]*?\bfrom\s+["']([^"']+)["']/g;

  while (queue.length > 0) {
    const file = queue.pop();

    if (file === undefined || seen.has(file)) {
      continue;
    }

    seen.add(file);
    const source = readFileSync(file, "utf8");

    for (const match of source.matchAll(importPattern)) {
      const specifier = match[1];

      if (specifier === undefined) {
        continue;
      }

      if (specifier.startsWith(".")) {
        queue.push(resolve(file, "..", specifier));
      } else {
        assert.ok(
          specifier.startsWith("node:"),
          `${file} imports non-builtin ${specifier}; converge runs before dependencies install`,
        );
      }
    }
  }
});
