#!/usr/bin/env node

import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Effect, FileSystem, Layer } from "effect";
import { createHash } from "node:crypto";
import { join } from "node:path";
import { CommandRunner, runChecked } from "../../lib/command.ts";
import { fail, runMain } from "../../lib/program.ts";
import openMono from "../openmono.json" with { type: "json" };
import { prepareTerminal } from "./terminal.ts";

const digest = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex");

const main = Effect.gen(function* () {
  const local = process.env.LOCALAPPDATA;
  const [name, option, extra] = process.argv.slice(2);
  const check = option === "--check";

  if (!name || (option !== undefined && !check) || extra !== undefined) {
    return yield* fail("Usage: node bootstrap/windows/apply.ts NAME [--check]", 2);
  }

  if (process.platform !== "win32" || !local) {
    return yield* fail("Run from Windows with LOCALAPPDATA set");
  }

  const pwsh = ["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"];
  yield* runChecked("pwsh.exe", [...pwsh, "if ($PSVersionTable.PSVersion.Major -ne 7) { exit 1 }"]);
  const terminal = yield* prepareTerminal(local, name, check);
  const fs = yield* FileSystem.FileSystem;
  const directory = join(local, "Microsoft", "Windows", "Fonts");
  const missing = [];

  for (const [file, hash] of Object.entries(openMono.files)) {
    const path = join(directory, file);

    if (!(yield* fs.exists(path))) {
      if (check) {
        return yield* fail(`Missing ${path}`);
      }

      missing.push({ file, hash, path });
    } else if (digest(yield* fs.readFile(path)) !== hash) {
      return yield* fail(`${path} differs from the pinned font; review before applying`);
    }
  }

  if (missing.length > 0) {
    yield* fs.makeDirectory(directory, { recursive: true });
    const stage = yield* fs.makeTempDirectoryScoped({ directory, prefix: ".openmono-" });
    const archive = join(stage, "OpenMonoNerd.zip");
    yield* runChecked("curl.exe", [
      "-q",
      "-fsSL",
      "--max-time",
      "120",
      "-o",
      archive,
      openMono.url,
    ]);

    if (digest(yield* fs.readFile(archive)) !== openMono.sha256) {
      return yield* fail("OpenMono Nerd archive failed SHA-256 verification");
    }

    yield* runChecked("tar.exe", [
      "-xf",
      archive,
      "-C",
      stage,
      ...missing.map(({ file }) => `${openMono.directory}/${file}`),
    ]);

    for (const { file, hash, path } of missing) {
      const source = join(stage, openMono.directory, file);

      if (digest(yield* fs.readFile(source)) !== hash) {
        return yield* fail(`${file} failed SHA-256 verification`);
      }

      yield* fs.link(source, path);
    }
  }

  for (const file of Object.keys(openMono.files)) {
    const style = file.slice("OpenMonoNerd-".length, -4).replace("BoldItalic", "Bold Italic");
    yield* runChecked(
      "pwsh.exe",
      [
        ...pwsh,
        String.raw`
      $ErrorActionPreference = 'Stop'
      $key = 'HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Fonts'
      if (!(Test-Path $key)) {
        if ($env:CHECK_ONLY) { throw "Missing $key" }
        New-Item -Path $key | Out-Null
      }
      $value = (Get-Item $key).GetValue($env:FONT_NAME)
      if ($null -eq $value -and !$env:CHECK_ONLY) {
        New-ItemProperty -Path $key -Name $env:FONT_NAME -Value $env:FONT_PATH -PropertyType String
      } elseif ($value -ne $env:FONT_PATH) { throw "Check registration of $env:FONT_NAME" }
    `,
      ],
      {
        env: {
          FONT_NAME: `OpenMono Nerd ${style} (TrueType)`,
          FONT_PATH: join(directory, file),
          CHECK_ONLY: check ? "1" : "",
        },
        output: "inherit",
      },
    );
  }

  yield* terminal.install;
}).pipe(Effect.scoped, Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices)));

runMain(main);
