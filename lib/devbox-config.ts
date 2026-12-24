import { Effect, FileSystem } from "effect";
import { join } from "node:path";

export function devboxConfigPath(env: NodeJS.ProcessEnv = process.env): string {
  return env.DEVBOX_CONFIG || join(env.HOME || "", ".config/dotfiles/devbox.env");
}

export function parseDevboxConfig(contents: string, home: string): ReadonlyMap<string, string> {
  const values = new Map<string, string>();

  for (const line of contents.split(/\r?\n/)) {
    const match = /^([A-Z][A-Z0-9_]*)=(.*)$/.exec(line.trim());

    if (!match?.[1] || match[2] === undefined) {
      continue;
    }

    const raw = match[2];

    const unquoted =
      raw.length >= 2 &&
      ((raw.startsWith('"') && raw.endsWith('"')) || (raw.startsWith("'") && raw.endsWith("'")))
        ? raw.slice(1, -1)
        : raw;

    values.set(match[1], unquoted.replaceAll("${HOME}", home).replaceAll("$HOME", home));
  }

  return values;
}

export const hasSudoPassword = Effect.fn("hasDevboxSudoPassword")(function* (
  env: NodeJS.ProcessEnv = process.env,
) {
  const fs = yield* FileSystem.FileSystem;

  const contents = yield* fs
    .readFileString(devboxConfigPath(env))
    .pipe(Effect.orElseSucceed(() => ""));

  return Boolean(parseDevboxConfig(contents, env.HOME || "").get("SUDO_AGE_CIPHERTEXT_FILE"));
});
