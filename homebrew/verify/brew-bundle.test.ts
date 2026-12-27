import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Effect, FileSystem, Layer } from "effect";
import assert from "node:assert/strict";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { CommandRunner } from "../../lib/command.ts";
import { test } from "vite-plus/test";

const repoRoot = resolve(fileURLToPath(new URL("../..", import.meta.url)));

const program = Effect.scoped(
  Effect.gen(function* () {
    const fs = yield* FileSystem.FileSystem;
    const runner = yield* CommandRunner;
    const temporary = yield* fs.makeTempDirectoryScoped({ prefix: "dotfiles-brew-bundle." });
    const bin = join(temporary, "bin");
    const prefix = join(temporary, "prefix");
    const external = join(temporary, "external-homebrew.plist");
    yield* fs.makeDirectory(bin);
    yield* fs.makeDirectory(prefix);
    yield* fs.writeFileString(
      external,
      '<?xml version="1.0" encoding="UTF-8"?>\n<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n<plist version="1.0"><dict><key>version</key><integer>1</integer><key>capabilities</key><array/></dict></plist>\n',
      { mode: 0o600 },
    );
    yield* fs.writeFileString(
      join(bin, "brew"),
      `#!/bin/sh
if [ "\${1:-}" = --prefix ]; then printf '%s\\n' "$FAKE_BREW_PREFIX"; exit 0; fi
if [ "$1 $2 $3" = "bundle list --cask" ]; then
  sed -n -E 's/^[[:space:]]*cask "([^"]+)".*/\\1/p' "$5"
  exit $?
fi
if [ "$1 $2 $3" = "bundle list --tap" ]; then
  ruby -e 'def tap(name, **); puts name; end; def brew(*); end; def cask(*); end; load ARGV.first' "$5"
  exit $?
fi
{ printf 'umask=%s\\n' "$(umask)"; printf 'no_auto_update=%s\\n' "\${HOMEBREW_NO_AUTO_UPDATE:-}"; [ -z "\${HOMEBREW_BUNDLE_DOTFILES_PROFILE:-}" ] || printf 'profile=%s\\n' "$HOMEBREW_BUNDLE_DOTFILES_PROFILE"; printf 'arg=%s\\n' "$@"; } >> "$FAKE_BREW_LOG"
if [ -n "\${FAKE_BREW_OUTPUT_DIR:-}" ]; then mkdir "$FAKE_BREW_OUTPUT_DIR/directory"; : > "$FAKE_BREW_OUTPUT_DIR/file"; : > "$FAKE_BREW_OUTPUT_DIR/executable"; chmod a+x "$FAKE_BREW_OUTPUT_DIR/executable"; fi
if [ "\${1:-}" = bundle ] && [ "\${2:-}" = cleanup ]; then while [ "$#" -gt 0 ]; do if [ "$1" = --file ]; then sed -n -E 's/^((brew|cask|tap) ".*")$/cleanup_entry=\\1/p' "$2" >> "$FAKE_BREW_LOG"; break; fi; shift; done; fi
if [ "\${1:-}" = bundle ] && [ "\${2:-}" = check ]; then exit "\${FAKE_BREW_CHECK_EXIT:-0}"; fi
exit "\${FAKE_BREW_EXIT:-0}"
`,
      { mode: 0o755 },
    );
    const path = `${bin}:${process.env.PATH || "/usr/bin:/bin"}`;
    const missingLocal = join(temporary, "missing/Brewfile.local");

    const execute = (
      script: string,
      args: ReadonlyArray<string>,
      log: string,
      extra: Readonly<Record<string, string>> = {},
      home = process.env.HOME || temporary,
    ) =>
      runner.run(process.execPath, [join(repoRoot, script), ...args], {
        env: {
          HOME: home,
          PATH: path,
          FAKE_BREW_LOG: log,
          FAKE_BREW_PREFIX: prefix,
          DOTFILES_EXTERNAL_HOMEBREW_FILE: external,
          DOTFILES_BREWFILE_LOCAL: missingLocal,
          ...extra,
        },
      });

    const directLog = join(temporary, "direct.log");
    const privateFile = join(prefix, "private-file");
    yield* fs.writeFileString(privateFile, "fixture", { mode: 0o600 });

    const bundle = Effect.fn("runBrewBundleFixture")(function* (
      profile: string,
      args: ReadonlyArray<string> = [],
    ) {
      const bundleLog = join(temporary, `${profile}-${args.join("-") || "bundle"}.log`);
      yield* fs.writeFileString(bundleLog, "");
      const result = yield* execute("homebrew/brew-bundle.ts", [...args, profile], bundleLog);
      assert.equal(result.status, 0, result.stderr);

      return yield* fs.readFileString(bundleLog);
    });

    const devbox = yield* bundle("devbox");
    assert.equal(devbox.includes("arg=uinaf/tap\n"), false);
    assert.ok((yield* bundle("workstation")).includes("arg=uinaf/tap\n"));
    assert.equal((devbox.match(/^arg=bundle$/gm) || []).length, 3);
    assert.equal((devbox.match(/^profile=devbox$/gm) || []).length, 3);

    for (const file of [
      "homebrew/Brewfile",
      "homebrew/Brewfile.desktop",
      "homebrew/Brewfile.devbox",
    ]) {
      assert.ok(devbox.includes(`arg=${join(repoRoot, file)}`));
    }

    const personal = yield* bundle("devbox personal");
    assert.equal((yield* fs.stat(privateFile)).mode & 0o777, 0o600);
    assert.ok(personal.includes("arg=uinaf/tap\n"));
    assert.ok((yield* bundle("workstation personal")).includes("arg=uinaf/tap\n"));
    assert.equal((personal.match(/^arg=bundle$/gm) || []).length, 4);

    for (const file of [
      "homebrew/Brewfile",
      "homebrew/Brewfile.devbox",
      "homebrew/Brewfile.personal",
      "homebrew/Brewfile.desktop",
    ]) {
      assert.ok(personal.includes(`arg=${join(repoRoot, file)}`));
    }

    const maintenance = yield* bundle("devbox personal", ["--maintenance"]);
    assert.equal((maintenance.match(/^arg=--no-upgrade$/gm) || []).length, 4);
    assert.doesNotMatch(maintenance, /^arg=(cleanup|trust)$/m);
    assert.equal((maintenance.match(/^arg=check$/gm) || []).length, 4);
    const missingLog = join(temporary, "missing-packages.log");

    const missing = yield* execute(
      "homebrew/brew-bundle.ts",
      ["--maintenance", "devbox"],
      missingLog,
      { FAKE_BREW_CHECK_EXIT: "1" },
    );

    assert.equal(missing.status, 0, missing.stderr);
    const missingCommands = yield* fs.readFileString(missingLog);
    assert.equal((missingCommands.match(/^arg=--no-upgrade$/gm) || []).length, 6);
    assert.equal((missingCommands.match(/^arg=check$/gm) || []).length, 3);

    const failedInstall = yield* execute(
      "homebrew/brew-bundle.ts",
      ["--maintenance", "devbox personal"],
      join(temporary, "failed-install.log"),
      { FAKE_BREW_CHECK_EXIT: "1", FAKE_BREW_EXIT: "19" },
    );

    assert.notEqual(failedInstall.status, 0);
    assert.match(failedInstall.stderr, /exited 19/);
    const cleanup = yield* bundle("devbox", ["--cleanup"]);
    assert.match(cleanup, /^arg=cleanup$/m);
    assert.match(cleanup, /^arg=--force$/m);
    assert.doesNotMatch(cleanup, /^cleanup_entry=brew "asc"$/m);
    assert.equal((yield* fs.glob("Brewfile.composed.*", { root: repoRoot })).length, 0);
    const managedConfig = join(temporary, "managed.plist");
    const managedLog = join(temporary, "managed.log");

    const capability = `<dict><key>packageType</key><string>cask</string>
      <key>name</key><string>uinaf/tap/slopwake</string>
      <key>validator</key><string>command</string>
      <key>path</key><string>${join(bin, "brew")}</string>
      <key>arguments</key><array><string>--version</string></array></dict>`;

    yield* fs.writeFileString(
      managedConfig,
      (yield* fs.readFileString(external)).replace("<array/>", `<array>${capability}</array>`),
      { mode: 0o600 },
    );

    const managed = yield* execute(
      "homebrew/brew-bundle.ts",
      ["--cleanup", "workstation"],
      managedLog,
      {
        DOTFILES_EXTERNAL_HOMEBREW_FILE: managedConfig,
      },
    );

    assert.equal(managed.status, 0, managed.stderr);
    const commands = yield* fs.readFileString(managedLog);
    assert.ok(commands.includes("arg=anomalyco/tap\n"));
    assert.equal(commands.includes("arg=uinaf/tap\n"), false);
    assert.equal(
      (yield* execute(
        "homebrew/brew-bundle.ts",
        ["--cleanup", "--maintenance", "devbox"],
        directLog,
      )).status,
      2,
    );
    assert.equal(
      (yield* execute("homebrew/brew-bundle.ts", ["--maintenance"], directLog)).status,
      2,
    );

    const local = join(temporary, "Brewfile.local");
    yield* fs.writeFileString(local, 'brew "local-tool"\ncask "local-app"', { mode: 0o600 });

    const withLocal = Effect.fn("runLocalBrewfileFixture")(function* (
      profile: string,
      args: ReadonlyArray<string> = [],
      extra: Readonly<Record<string, string>> = {},
    ) {
      const localLog = join(temporary, `local-${profile}-${args.join("-") || "bundle"}.log`);
      yield* fs.writeFileString(localLog, "");

      const result = yield* execute("homebrew/brew-bundle.ts", [...args, profile], localLog, {
        DOTFILES_BREWFILE_LOCAL: local,
        ...extra,
      });

      return { result, log: yield* fs.readFileString(localLog) };
    });

    const localInstall = yield* withLocal("devbox");
    assert.equal(localInstall.result.status, 0, localInstall.result.stderr);
    assert.equal((localInstall.log.match(/^arg=bundle$/gm) || []).length, 4);
    assert.ok(
      localInstall.log.indexOf(`arg=${local}\n`) >
        localInstall.log.indexOf(`arg=${join(repoRoot, "homebrew/Brewfile.devbox")}\n`),
    );
    const localMaintenance = yield* withLocal("devbox", ["--maintenance"]);
    assert.equal(localMaintenance.result.status, 0, localMaintenance.result.stderr);
    assert.equal((localMaintenance.log.match(/^arg=check$/gm) || []).length, 4);
    assert.ok(localMaintenance.log.includes(`arg=${local}`));
    const localCleanup = yield* withLocal("devbox", ["--cleanup"]);
    assert.equal(localCleanup.result.status, 0, localCleanup.result.stderr);
    assert.doesNotMatch(localCleanup.log, /^cleanup_entry=brew "asc"$/m);
    assert.match(localCleanup.log, /^cleanup_entry=brew "local-tool"$/m);
    assert.match(localCleanup.log, /^cleanup_entry=cask "local-app"$/m);
    assert.equal((yield* fs.glob("Brewfile.composed.*", { root: repoRoot })).length, 0);
    yield* fs.chmod(local, 0o644);
    const worldReadable = yield* withLocal("devbox");
    assert.equal(worldReadable.result.status, 0, worldReadable.result.stderr);
    yield* fs.chmod(local, 0o666);
    const writableLocal = yield* withLocal("devbox");
    assert.equal(writableLocal.result.status, 1);
    assert.match(
      writableLocal.result.stderr,
      /unsafe local Brewfile: .* must not be group or world writable/,
    );
    assert.equal(writableLocal.log.includes("arg=bundle"), false);
    yield* fs.chmod(local, 0o600);
    const localLink = join(temporary, "Brewfile.local.link");
    yield* fs.symlink(local, localLink);
    const linked = yield* withLocal("devbox", [], { DOTFILES_BREWFILE_LOCAL: localLink });
    assert.equal(linked.result.status, 1);
    assert.match(linked.result.stderr, /invalid local Brewfile: .* must be a regular file/);
    const directory = yield* withLocal("devbox", [], { DOTFILES_BREWFILE_LOCAL: temporary });
    assert.equal(directory.result.status, 1);
    assert.match(directory.result.stderr, /invalid local Brewfile: .* must be a regular file/);
  }).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices))),
);

test("Homebrew bundles preserve profile boundaries, local declarations and maintenance failures", () =>
  Effect.runPromise(program));
