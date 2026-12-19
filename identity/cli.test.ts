import { Schema } from "effect";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test } from "vite-plus/test";

test("agent identity lifecycle preserves keys and reports drift without leaking secrets", (t) => {
  const home = mkdtempSync(join(tmpdir(), "identity-test-"));
  t.onTestFinished(() => rmSync(home, { recursive: true, force: true }));

  const env = {
    HOME: home,
    PATH: process.env.PATH,
    GIT_CONFIG_NOSYSTEM: "1",
    XDG_CONFIG_HOME: join(home, ".config"),
  };

  const run = (args: Array<string>, code = 0) => {
    const result = spawnSync(resolve("dotfiles"), ["identity", ...args, "--json"], {
      env,
      cwd: home,
      encoding: "utf8",
      timeout: 15_000,
    });

    assert.equal(result.status, code, result.stderr + result.stdout);
    assert.doesNotMatch(result.stdout, /PRIVATE KEY|AGE-SECRET|fixture-secret/);

    return Schema.decodeUnknownSync(
      Schema.Struct({
        status: Schema.String,
        completed: Schema.Array(Schema.String),
        pending: Schema.optionalKey(Schema.Array(Schema.String)),
        principal: Schema.optionalKey(Schema.Struct({ email: Schema.String })),
      }),
    )(JSON.parse(result.stdout));
  };

  const file = join(home, "input.toml");
  const key = join(home, ".ssh/identity_signing");
  const age = join(home, ".config/fnox/age.txt");
  const signer = join(home, ".local/libexec/dotfiles/git-ssh-sign-agentless");
  mkdirSync(join(home, ".local/libexec/dotfiles"), { recursive: true });
  copyFileSync(
    "chezmoi/private_dot_local/private_libexec/private_dotfiles/private_executable_git-ssh-sign-agentless",
    signer,
  );
  chmodSync(signer, 0o700);
  mkdirSync(join(home, ".config/dotfiles"), { recursive: true });
  writeFileSync(join(home, ".config/dotfiles/profile"), "developer\n");
  writeFileSync(
    join(home, ".gitconfig"),
    "[gpg]\nformat = ssh\n[include]\npath = ~/.gitconfig.local\n",
  );

  writeFileSync(file, 'secret="fixture-secret"');
  run(["init", "--from", file], 1);
  writeFileSync(file, '[principal]\nname="Test Developer"\nemail="dev@example.com"\n');
  run(["init", "--from", file]);
  run(["init", "--from", file]);
  assert.equal(run(["plan"]).status, "changes_required");
  run(["doctor"], 1);
  assert.ok(!existsSync(key) && !existsSync(age));
  const first = run(["apply"]);
  assert.equal(first.status, "needs_authorization");
  assert.ok(first.pending?.includes("github.register_signing_key"));
  assert.equal(statSync(age).mode & 0o777, 0o600);
  const signature = readFileSync(key);
  const before = statSync(join(home, ".gitconfig.local")).mtimeMs;
  assert.deepEqual(run(["apply"]).completed, []);
  assert.equal(statSync(join(home, ".gitconfig.local")).mtimeMs, before);
  run(["doctor"]);
  assert.equal(run(["show"]).principal?.email, "dev@example.com");
  const commit = spawnSync("git", ["init", "-q"], { env, cwd: home });
  assert.equal(commit.status, 0);

  const signed = spawnSync("git", ["commit", "--allow-empty", "-m", "test"], {
    env,
    cwd: home,
    encoding: "utf8",
  });

  assert.equal(signed.status, 0, signed.stderr);
  assert.equal(spawnSync("git", ["verify-commit", "HEAD"], { env, cwd: home }).status, 0);
  const legacy = join(home, ".config/sops/age/keys.txt");

  mkdirSync(join(home, ".config/sops/age"), { recursive: true });
  renameSync(age, legacy);
  rmSync(join(home, ".config/dotfiles/identity.json"));
  rmSync(join(home, ".gitconfig.local"));
  writeFileSync(join(home, ".ssh/config.local"), "Host github.com\n  User git\n");
  run(["apply"], 1);
  assert.equal(realpathSync(age), realpathSync(legacy));
  rmSync(join(home, ".ssh/config.local"));
  assert.deepEqual(run(["apply"]).completed, ["git.configure"]);
  assert.deepEqual(readFileSync(key), signature);
  run(["doctor"]);
  chmodSync(key, 0o644);
  run(["apply"], 1);
  assert.deepEqual(readFileSync(key), signature);
  chmodSync(key, 0o600);
  rmSync(age);
  run(["apply"], 1);
  assert.ok(!existsSync(age));
}, 60_000);
