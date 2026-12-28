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
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test } from "vite-plus/test";

const cli = resolve(
  process.env.DOTFILES_TEST_NATIVE === "1"
    ? "bootstrap/native/target/release/dotfiles"
    : "dotfiles",
);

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
    const result = spawnSync(cli, ["identity", ...args, "--json"], {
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
  writeFileSync(join(home, ".config/dotfiles/profile"), "base\n");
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
  const ageIdentity = readFileSync(age);
  const publicKey = readFileSync(`${key}.pub`, "utf8").trim();
  writeFileSync(
    join(home, ".config/git/identities"),
    '[includeIf "gitdir:~/work/"]\npath = work\n',
  );
  writeFileSync(
    join(home, ".config/git/work"),
    `[user]\nemail = work@example.org\nsigningkey = key::${publicKey}\n`,
  );
  rmSync(join(home, ".config/dotfiles/identity.json"));
  rmSync(join(home, ".gitconfig.local"));
  writeFileSync(join(home, ".ssh/config.local"), "Host github.com\n  User git\n");
  run(["apply"], 1);
  rmSync(join(home, ".ssh/config.local"));
  assert.deepEqual(run(["apply"]).completed, ["git.configure"]);
  assert.ok(
    readFileSync(join(home, ".config/git/allowed_signers.local"), "utf8").includes(
      `work@example.org ${publicKey}`,
    ),
  );
  assert.deepEqual(readFileSync(age), ageIdentity);
  assert.deepEqual(readFileSync(key), signature);
  run(["doctor"]);
  chmodSync(key, 0o644);
  run(["apply"], 1);
  assert.deepEqual(readFileSync(key), signature);
  chmodSync(key, 0o600);
  rmSync(join(home, ".config/dotfiles/identity.json"));
  writeFileSync(
    join(home, ".config/dotfiles/identity.toml"),
    `${readFileSync(file, "utf8")}\n[ssh]\nauthentication="~/.ssh/identity_signing"\nsigning="~/.ssh/identity_signing"\n`,
  );
  run(["plan"]);
  run(["apply"]);
  run(["doctor"]);
  assert.deepEqual(run(["apply"]).completed, []);
  assert.deepEqual(readFileSync(key), signature);
  rmSync(age);
  run(["apply"], 1);
  assert.ok(!existsSync(age));
}, 60_000);

test("application identity isolates multiple installations and rejects human configuration", (t) => {
  const home = mkdtempSync(join(tmpdir(), "app-test-"));
  t.onTestFinished(() => rmSync(home, { recursive: true, force: true }));
  const file = join(home, "app.toml");
  const env = { HOME: home, PATH: process.env.PATH, GIT_CONFIG_NOSYSTEM: "1" };

  const call = (action: string, status = 0) => {
    const result = spawnSync(
      cli,
      ["identity", action, ...(action === "init" ? ["--from", file] : []), "--json"],
      { env, cwd: home, encoding: "utf8" },
    );

    assert.equal(result.status, status, result.stderr + result.stdout);
    assert.doesNotMatch(result.stdout, /fixture-secret/);

    return result.stdout;
  };

  writeFileSync(
    file,
    `[principal]
kind="application"
name="test-app"
email="123+test-app[bot]@users.noreply.github.com"
[github]
provider="gh-app-auth"
app_id=1
[[github.installations]]
account="example"
id=2
patterns=["github.com/example/project"]
[[github.installations]]
account="other"
id=3
patterns=["github.com/other/*"]
[git]
transport="https"
signing="github-api"
`,
  );
  call("init");
  call("apply", 1);
  const config = join(home, ".config/gh/extensions/gh-app-auth");
  const helper = join(home, ".local/share/gh/extensions/gh-app-auth");
  mkdirSync(join(config, "keys"), { recursive: true });
  mkdirSync(helper, { recursive: true });
  writeFileSync(join(config, "keys/test-app.pem"), "fixture-secret", { mode: 0o600 });
  writeFileSync(join(helper, "gh-app-auth"), '#!/bin/sh\n[ "$*" = "list --verify-keys" ]\n', {
    mode: 0o700,
  });
  const git = join(home, ".gitconfig");
  writeFileSync(git, "[user]\n name = Existing\n", { mode: 0o600 });
  call("apply", 1);
  assert.ok(!existsSync(join(config, "config.yml")));
  rmSync(git);
  call("plan");
  assert.ok(!existsSync(git));
  call("apply");
  assert.match(call("apply"), /"completed":\[\]/);
  call("doctor");
  assert.match(readFileSync(join(config, "config.yml"), "utf8"), /installation_id: 3/);
  assert.equal(
    spawnSync(
      "git",
      ["config", "--global", "--includes", "--get-all", "credential.https://github.com.helper"],
      { cwd: home, env, encoding: "utf8" },
    ).stdout,
    `\n!${helper}/gh-app-auth git-credential\n`,
  );
  assert.ok(!existsSync(join(home, ".ssh")) && !existsSync(join(home, ".config/fnox")));
}, 60_000);
