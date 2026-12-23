#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Console, Effect, FileSystem, Layer, Option, Schema } from "effect";
import { isAbsolute, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { CommandRunner, runCommand } from "../lib/command.ts";
import type { CommandResult } from "../lib/command.ts";
import { CliFailure, fail, runMain } from "../lib/program.ts";
import { devboxConfigPath, parseDevboxConfig } from "../lib/devbox-config.ts";

const repoRoot = resolve(fileURLToPath(new URL("..", import.meta.url)));
const askpass = join(repoRoot, "identity/sudo-age-askpass.sh");
const home = process.env.HOME || "";
const configPath = devboxConfigPath();

const defaultSudoIdentity =
  process.env.SUDO_AGE_IDENTITY_FILE || join(home, ".config/dotfiles/sudo-age-identity.txt");

const usage = `Usage:
  identity/devbox-sudo.ts -- <command> [args...]
  identity/devbox-sudo.ts --nested -- <command> [args...]

Decrypts the configured age ciphertext only through the fixed sudo askpass process.`;

const DevboxSudoConfig = Schema.Struct({
  SUDO_AGE_CIPHERTEXT_FILE: Schema.NonEmptyString,
  SUDO_AGE_IDENTITY_FILE: Schema.optional(Schema.NonEmptyString),
});

const parseConfig = Effect.fn("parseSudoConfig")(function* (contents: string) {
  const values = Object.fromEntries(parseDevboxConfig(contents, home));

  const parsed = yield* Schema.decodeUnknownEffect(DevboxSudoConfig)(values).pipe(
    Effect.mapError(
      (error) =>
        new CliFailure({
          exitCode: 1,
          message: `invalid sudo configuration in ${configPath}: ${error.message}`,
        }),
    ),
  );

  return parsed;
});

const runRaw = Effect.fn("runSudoCommand")(function* (
  command: string,
  args: ReadonlyArray<string>,
  options: {
    readonly env?: Readonly<Record<string, string>>;
    readonly extendEnv?: boolean;
    readonly output?: "capture" | "inherit" | "ignore";
    readonly stdin?: "ignore" | "inherit";
  } = {},
): Effect.fn.Return<CommandResult, CliFailure, CommandRunner> {
  return yield* runCommand(command, args, {
    ...options,
    output: options.output ?? "inherit",
    stdin: options.stdin ?? "inherit",
  });
});

const executable = Effect.fn("sudoExecutable")(function* (path: string) {
  const fs = yield* FileSystem.FileSystem;
  const info = yield* fs.stat(path).pipe(Effect.option);

  return Option.isSome(info) && info.value.type === "File" && (info.value.mode & 0o111) !== 0;
});

const findFixedExecutable = Effect.fn("findFixedSudoExecutable")(function* (
  paths: ReadonlyArray<string>,
) {
  for (const path of paths) {
    if (yield* executable(path)) {
      return path;
    }
  }

  return undefined;
});

function sanitizedEnvironment(extra: Readonly<Record<string, string>>) {
  const environment: Record<string, string> = {};

  for (const [key, value] of Object.entries(process.env)) {
    if (key !== "SUDO_PASSWORD_AGE" && value !== undefined) {
      environment[key] = value;
    }
  }

  return { ...environment, ...extra };
}

const validateOwnerFileMode = Effect.fn("validateSudoFileMode")(function* (
  path: string,
  missing: string,
) {
  const fs = yield* FileSystem.FileSystem;
  const info = yield* fs.stat(path).pipe(Effect.option);

  if (Option.isNone(info) || info.value.type !== "File") {
    return yield* fail(missing);
  }

  if ((info.value.mode & 0o777) !== 0o600) {
    return yield* fail(`${path} mode is ${(info.value.mode & 0o777).toString(8)}, expected 600`);
  }
});

const consumeSecret = Effect.fn("consumeSudoSecret")(function* (
  raw: ReadonlyArray<string>,
  { ciphertext, identityFile }: { readonly ciphertext: string; readonly identityFile: string },
) {
  const args = [...raw];
  const nested = args[0] === "--nested";

  if (nested) {
    args.shift();
  }

  if (args[0] === "--") {
    args.shift();
  }

  if (args.length === 0) {
    return yield* fail("missing sudo command");
  }

  if (!ciphertext) {
    return yield* fail("sudo credential is empty");
  }

  if (!(yield* executable("/usr/bin/sudo"))) {
    return yield* fail("missing /usr/bin/sudo");
  }

  if (!(yield* executable(askpass))) {
    return yield* fail("missing sudo askpass helper");
  }

  yield* validateOwnerFileMode(identityFile, `missing ${identityFile}`);

  const age = yield* findFixedExecutable([
    "/opt/homebrew/bin/age",
    "/usr/local/bin/age",
    "/usr/bin/age",
  ]);

  if (!age) {
    return yield* fail("missing age");
  }

  const fs = yield* FileSystem.FileSystem;
  const tmpBase = (process.env.TMPDIR || "/tmp").replace(/\/$/, "") || "/";

  if (!isAbsolute(tmpBase) || !(yield* fs.exists(tmpBase))) {
    return yield* fail("invalid temporary directory");
  }

  return yield* Effect.scoped(
    Effect.gen(function* () {
      const temporary = yield* fs.makeTempDirectoryScoped({
        directory: tmpBase,
        prefix: "dotfiles-sudo.",
      });

      yield* fs.chmod(temporary, 0o700);
      const ciphertextFile = join(temporary, "password.age");
      yield* fs.writeFileString(ciphertextFile, `${ciphertext}\n`, { mode: 0o600 });

      if (!nested) {
        const result = yield* runRaw("/usr/bin/sudo", ["-k", "-A", "-p", "", "--", ...args], {
          env: sanitizedEnvironment({
            SUDO_ASKPASS: askpass,
            SUDO_AGE_BIN: age,
            SUDO_AGE_IDENTITY_FILE: identityFile,
            SUDO_AGE_CIPHERTEXT_FILE: ciphertextFile,
          }),
          extendEnv: false,
        });

        if (result.status !== 0) {
          return yield* fail(`sudo command exited ${result.status}`, result.status);
        }

        return;
      }

      const nestedAskpass = join(temporary, "askpass");
      yield* fs.copyFile(askpass, nestedAskpass);
      yield* fs.chmod(nestedAskpass, 0o700);
      yield* fs.symlink(age, join(temporary, "age"));
      yield* fs.symlink(identityFile, join(temporary, "identity"));
      const env = sanitizedEnvironment({ SUDO_ASKPASS: nestedAskpass });

      const validated = yield* runRaw("/usr/bin/sudo", ["-k", "-A", "-p", "", "-v"], {
        env,
        extendEnv: false,
      });

      if (validated.status !== 0) {
        return yield* fail(`sudo validation exited ${validated.status}`, validated.status);
      }

      const child = yield* runRaw(args[0], args.slice(1), { env, extendEnv: false });

      if (child.status !== 0) {
        return yield* fail(`nested command exited ${child.status}`, child.status);
      }
    }),
  );
});

const program = Effect.gen(function* () {
  const args = process.argv.slice(2);

  if (args.length === 1 && (args[0] === "-h" || args[0] === "--help")) {
    yield* Console.log(usage);

    return;
  }

  if (args[0] === "--") {
    args.shift();
  }

  if (args.length === 0) {
    yield* Console.error(usage);

    return yield* fail("missing command", 2);
  }

  yield* validateOwnerFileMode(configPath, `missing ${configPath}`);
  const fs = yield* FileSystem.FileSystem;
  const config = yield* parseConfig(yield* fs.readFileString(configPath));

  const sudoIdentity =
    process.env.SUDO_AGE_IDENTITY_FILE || config.SUDO_AGE_IDENTITY_FILE || defaultSudoIdentity;

  yield* validateOwnerFileMode(
    config.SUDO_AGE_CIPHERTEXT_FILE,
    `missing sudo ciphertext: ${config.SUDO_AGE_CIPHERTEXT_FILE}`,
  );

  const ciphertext = (yield* fs.readFileString(config.SUDO_AGE_CIPHERTEXT_FILE)).trim();

  return yield* consumeSecret(args, { ciphertext, identityFile: sudoIdentity });
}).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

runMain(program);
