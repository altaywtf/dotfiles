#!/usr/bin/env node

import { templateData } from "../profiles/selection.ts";
import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Cause, Console, Effect, FileSystem, Layer } from "effect";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { CommandRunner } from "../lib/command.ts";
import { fail, runMain } from "../lib/program.ts";

const repoRoot = resolve(fileURLToPath(new URL("..", import.meta.url)));
const configurator = join(repoRoot, "identity/configure-git.ts");

const signerSource = join(
  repoRoot,
  "chezmoi/private_dot_local/private_libexec/private_dotfiles/private_executable_git-ssh-sign-agentless",
);

const program = Effect.scoped(
  Effect.gen(function* () {
    for (const key of Object.keys(process.env)) {
      if (key.startsWith("GIT_") && !["GIT_USER_NAME", "GIT_USER_EMAIL"].includes(key)) {
        delete process.env[key];
      }
    }

    const fs = yield* FileSystem.FileSystem;
    const runner = yield* CommandRunner;
    const temporary = yield* fs.makeTempDirectoryScoped({ prefix: "dotfiles-configure-git." });

    const run = (
      command: string,
      args: ReadonlyArray<string>,
      env: Readonly<Record<string, string>> = {},
    ) => runner.run(command, args, { env });

    const makeHome = Effect.fn("makeGitFixtureHome")(function* (name: string, encrypted = false) {
      const home = join(temporary, name);
      const signer = join(home, ".local/libexec/dotfiles/git-ssh-sign-agentless");
      yield* fs.makeDirectory(join(home, ".colima"), { recursive: true });
      yield* fs.makeDirectory(join(home, ".ssh/config.d"), { recursive: true });
      yield* fs.makeDirectory(dirname(signer), { recursive: true });
      yield* fs.writeFileString(join(home, ".colima/ssh_config"), "");
      yield* fs.copyFile(signerSource, signer);
      yield* fs.chmod(signer, 0o700);
      assert.equal(
        (yield* run("git", ["config", "--global", "gpg.format", "ssh"], { HOME: home })).status,
        0,
      );
      assert.equal(
        (yield* run("git", ["config", "--global", "include.path", join(home, ".gitconfig.local")], {
          HOME: home,
        })).status,
        0,
      );

      const rendered = yield* runner.run("chezmoi", [
        "--source",
        join(repoRoot, "chezmoi"),
        "--destination",
        home,
        "--override-data",
        JSON.stringify(templateData("devbox")),
        "cat",
        join(home, ".ssh/config"),
      ]);

      assert.equal(rendered.status, 0, rendered.stderr);

      const ssh = rendered.stdout
        .replaceAll("~/.ssh", `${home}/.ssh`)
        .replaceAll("~/.colima", `${home}/.colima`);

      yield* fs.writeFileString(join(home, ".ssh/config"), ssh, { mode: 0o600 });
      const key = join(home, ".ssh/signing");

      const generated = yield* run("ssh-keygen", [
        "-q",
        "-t",
        "ed25519",
        "-N",
        encrypted ? "fixture-passphrase" : "",
        "-f",
        key,
      ]);

      assert.equal(generated.status, 0, generated.stderr);

      return { home, key, signer };
    });

    const configure = (
      home: string,
      profile: string,
      signingKey: string,
      identity = signingKey,
      extra: Readonly<Record<string, string>> = {},
    ) =>
      run(process.execPath, [configurator, "--profile", profile, "--non-interactive"], {
        HOME: home,
        GIT_USER_NAME: "Example User",
        GIT_USER_EMAIL: "example@example.com",
        GIT_SIGNING_KEY: signingKey,
        GIT_SSH_IDENTITY_FILE: identity,
        GIT_SIGN_COMMITS: "true",
        ...(process.platform === "linux" ? { TMPDIR: "/dev/shm" } : null),
        ...extra,
      });

    const renderSsh = Effect.fn("renderSshConfig")(function* (data: string) {
      const rendered = yield* runner.run("chezmoi", [
        "--source",
        join(repoRoot, "chezmoi"),
        "--destination",
        temporary,
        "--override-data",
        data,
        "cat",
        join(temporary, ".ssh/config"),
      ]);

      assert.equal(rendered.status, 0, rendered.stderr);

      return rendered.stdout;
    });

    const source = yield* renderSsh(JSON.stringify(templateData("devbox")));
    assert.equal(source.split("\n")[0], "Include ~/.ssh/github.config");
    assert.match(source, /^Include ~\/\.ssh\/config\.d\/\*\.conf$/m);

    const darwin = yield* renderSsh(
      JSON.stringify({ ...templateData("devbox"), chezmoi: { os: "darwin" } }),
    );

    assert.match(darwin, /^Include ~\/\.colima\/ssh_config$/m);

    const linux = yield* renderSsh(
      JSON.stringify({ ...templateData("devbox"), chezmoi: { os: "linux" } }),
    );

    assert.doesNotMatch(linux, /colima/);

    const personal = yield* makeHome("personal");
    yield* fs.writeFileString(
      join(personal.home, ".ssh/config.local"),
      `Host unrelated.example\n  User example\n\nHost *\n  IdentityAgent /tmp/preexisting-agent.sock\n  IdentityFile /tmp/preexisting-identity\n`,
    );
    const configured = yield* configure(personal.home, "workstation personal", personal.key);
    assert.equal(configured.status, 0, configured.stderr);
    const local = join(personal.home, ".gitconfig.local");
    assert.equal(
      (yield* run("git", ["config", "--file", local, "--get", "user.signingkey"])).stdout.trim(),
      personal.key,
    );
    assert.equal(
      (yield* run("git", ["config", "--file", local, "--get", "gpg.ssh.program"])).stdout.trim(),
      personal.signer,
    );
    assert.match(yield* fs.readFileString(personal.signer), /^unset SSH_AUTH_SOCK$/m);
    const github = join(personal.home, ".ssh/github.config");
    assert.equal(
      (yield* fs.readFileString(github)).match(/^# dotfiles: github-ssh begin$/gm)?.length,
      1,
    );

    const before = createHash("sha256")
      .update(yield* fs.readFile(github))
      .digest("hex");

    assert.equal((yield* configure(personal.home, "workstation", personal.key)).status, 0);
    assert.equal(
      createHash("sha256")
        .update(yield* fs.readFile(github))
        .digest("hex"),
      before,
    );

    const effective = yield* run("ssh", [
      "-F",
      join(personal.home, ".ssh/config"),
      "-G",
      "github.com",
    ]);

    assert.match(effective.stdout, /^identityagent none$/m);
    assert.match(effective.stdout, /^identityfile .*\/\.ssh\/signing$/m);

    const proof = join(personal.home, "proof");
    assert.equal((yield* run("git", ["init", "-q", proof], { HOME: personal.home })).status, 0);
    yield* fs.writeFileString(join(proof, "proof.txt"), "agentless signing proof\n");
    assert.equal(
      (yield* run("git", ["-C", proof, "add", "proof.txt"], { HOME: personal.home })).status,
      0,
    );

    const commit = yield* run(
      "git",
      ["-C", proof, "commit", "-q", "-m", "test: prove agentless signing"],
      { HOME: personal.home },
    );

    assert.equal(commit.status, 0, commit.stderr);
    assert.equal(
      (yield* run("git", ["-C", proof, "verify-commit", "HEAD"], { HOME: personal.home })).status,
      0,
    );

    const workKey = join(personal.home, ".ssh/work");
    assert.equal(
      (yield* run("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-f", workKey])).status,
      0,
    );
    const workDir = join(personal.home, "work");
    const identities = join(personal.home, ".config/git/identities");
    const workPattern = join(yield* fs.realPath(personal.home), "work");
    const identitiesSource = `[includeIf "gitdir:${workPattern}/"]\n\tpath = work\n[includeIf "gitdir:~/absent/"]\n\tpath = absent\n`;
    yield* fs.writeFileString(identities, identitiesSource);
    yield* fs.writeFileString(
      join(personal.home, ".config/git/work"),
      `[user]\n\tname = Work User\n\temail = work@example.com\n\tsigningkey = ~/.ssh/work\n`,
    );
    assert.equal(
      (yield* run("git", ["config", "--global", "--add", "include.path", identities], {
        HOME: personal.home,
      })).status,
      0,
    );
    const rerun = yield* configure(personal.home, "workstation personal", personal.key);
    assert.equal(rerun.status, 0, rerun.stderr);
    assert.match(rerun.stderr, /directory identity include file is missing: .*\/absent$/m);
    assert.equal(yield* fs.readFileString(identities), identitiesSource);
    assert.match(
      yield* fs.readFileString(join(personal.home, ".config/git/allowed_signers.local")),
      /^work@example\.com ssh-ed25519 /m,
    );
    assert.equal((yield* run("git", ["init", "-q", workDir], { HOME: personal.home })).status, 0);
    yield* fs.writeFileString(join(workDir, "proof.txt"), "directory identity proof\n");
    assert.equal(
      (yield* run("git", ["-C", workDir, "add", "proof.txt"], { HOME: personal.home })).status,
      0,
    );

    const workCommit = yield* run(
      "git",
      ["-C", workDir, "commit", "-q", "-m", "test: prove directory identity"],
      { HOME: personal.home },
    );

    assert.equal(workCommit.status, 0, workCommit.stderr);

    const workLog = yield* run("git", ["-C", workDir, "log", "-1", "--format=%an|%ae|%G?|%GF"], {
      HOME: personal.home,
    });

    const workFingerprint = (yield* run("ssh-keygen", ["-lf", workKey])).stdout.split(" ")[1];
    assert.equal(workLog.stdout.trim(), `Work User|work@example.com|G|${workFingerprint}`);

    yield* fs.writeFileString(
      join(personal.home, ".ssh/config.d/github-work.conf"),
      `Host github-work\n  HostName github.com\n  User git\n  CanonicalizeHostname no\n  IdentityFile ${workKey}\n  IdentitiesOnly yes\n  IdentityAgent none\n`,
    );
    yield* fs.writeFileString(
      join(personal.home, ".ssh/config.local"),
      `Host *\n  CanonicalizeHostname yes\n`,
    );

    const alias = yield* run("ssh", [
      "-F",
      join(personal.home, ".ssh/config"),
      "-G",
      "github-work",
    ]);

    assert.equal(alias.status, 0, alias.stderr);
    assert.match(alias.stdout, /^hostname github\.com$/m);
    assert.deepEqual(
      alias.stdout.split("\n").filter((line) => line.startsWith("identityfile ")),
      [`identityfile ${workKey}`],
    );

    const encrypted = yield* makeHome("encrypted", true);
    const encryptedResult = yield* configure(encrypted.home, "workstation personal", encrypted.key);
    assert.equal(encryptedResult.status, 1);
    assert.match(encryptedResult.stderr, /must be an unencrypted SSH private key/);
    const permissive = yield* makeHome("permissive");
    yield* fs.chmod(permissive.key, 0o644);

    const permissiveResult = yield* configure(
      permissive.home,
      "workstation personal",
      permissive.key,
    );

    assert.equal(permissiveResult.status, 1);
    assert.match(permissiveResult.stderr, /permissions must be owner-only/);
    const invalid = yield* makeHome("invalid");
    yield* fs.writeFileString(invalid.key, "not a private key\n", { mode: 0o600 });
    const invalidResult = yield* configure(invalid.home, "workstation personal", invalid.key);
    assert.equal(invalidResult.status, 1);
    assert.match(invalidResult.stderr, /key file is not an SSH private key/);

    yield* Console.log("ok Git bootstrap preserves developer signing");
  }).pipe(
    Effect.catchCause((cause) => fail(Cause.pretty(cause))),
    Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)),
  ),
);

runMain(program);
