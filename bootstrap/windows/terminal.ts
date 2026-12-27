import { Effect, FileSystem, Schema } from "effect";
import { join } from "node:path";
import { fail } from "../../lib/program.ts";

const scheme = {
  name: "Dotfiles GitHub Dark High Contrast",
  black: "#7a828e",
  red: "#ff9492",
  green: "#28d751",
  yellow: "#f0b72f",
  blue: "#71b7ff",
  purple: "#cb9eff",
  cyan: "#39c5cf",
  white: "#f0f6fc",
  brightBlack: "#9ea7b3",
  brightRed: "#ffb1af",
  brightGreen: "#4ae168",
  brightYellow: "#f7c843",
  brightBlue: "#91cbff",
  brightPurple: "#dbb7ff",
  brightCyan: "#56d4dd",
  brightWhite: "#ffffff",
  background: "#000000",
  foreground: "#ffffff",
  cursorColor: "#71b7ff",
  selectionBackground: "#ffffff",
};

export const prepareTerminal = Effect.fn("windows.prepareTerminal")(function* (
  local: string,
  name: string,
  check: boolean,
) {
  if (!Schema.is(Schema.String.check(Schema.isPattern(/^[a-zA-Z0-9][a-zA-Z0-9-]{0,63}$/)))(name)) {
    return yield* fail("Use a profile name with letters, digits and hyphens");
  }

  const directory = join(local, "Microsoft", "Windows Terminal", "Fragments", "Dotfiles");
  const path = join(directory, "terminal.json");

  const profile = {
    name,
    commandline: "pwsh.exe",
    font: { face: "OpenMono Nerd", size: 16 },
    colorScheme: scheme.name,
  };

  const text = `${JSON.stringify({ profiles: [profile], schemes: [scheme] }, null, 2)}\n`;
  const fs = yield* FileSystem.FileSystem;

  if (yield* fs.exists(path)) {
    if ((yield* fs.readFileString(path)) !== text) {
      return yield* fail(
        `${path} differs; review it and move it outside Fragments before applying`,
      );
    }

    return { install: Effect.void };
  }

  if (check) {
    return yield* fail(`Missing ${path}`);
  }

  return {
    install: Effect.gen(function* () {
      yield* fs.makeDirectory(directory, { recursive: true });
      yield* fs.writeFileString(path, text, { flag: "wx" });
    }),
  };
});
