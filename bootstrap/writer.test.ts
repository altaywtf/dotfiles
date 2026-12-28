import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test } from "vite-plus/test";

test.runIf(process.env.DOTFILES_TEST_NATIVE === "1")(
  "native and TypeScript writers preserve identical base files and modes",
  (t) => {
    const root = realpathSync(mkdtempSync(join(tmpdir(), "writer parity ")));
    t.onTestFinished(() => rmSync(root, { recursive: true, force: true }));
    const home = join(root, "home");
    const bin = join(root, "bin");
    mkdirSync(bin, { mode: 0o700 });
    writeFileSync(join(bin, "systemctl"), "#!/bin/sh\nexit 1\n", { mode: 0o755 });
    const template = readFileSync("chezmoi/.chezmoitemplates/mise.toml", "utf8");
    const version = /^chezmoi = "([^"]+)"$/m.exec(template)?.[1];
    assert.ok(version);

    const renderer = execFileSync(
      "mise",
      ["--no-config", "which", "chezmoi", "--tool", `chezmoi@${version}`],
      { encoding: "utf8" },
    ).trim();

    writeFileSync(
      join(bin, "mise"),
      `#!/bin/sh\n[ "$*" = "--no-config which chezmoi --tool chezmoi@${version}" ] || exit 1\nprintf '%s\\n' "$RENDERER"\n`,
      { mode: 0o755 },
    );

    const env = {
      HOME: home,
      PATH: `${bin}:${dirname(renderer)}:/usr/bin:/bin`,
      RENDERER: renderer,
    };

    const files = [
      ".zshrc",
      ".zshenv",
      ".claude/settings.json",
      ".config/mise/config.toml",
      ".ssh/config",
      ".config/topgrade.toml",
      ...(process.platform === "darwin"
        ? ["Library/LaunchAgents/local.dotfiles.software-update.plist"]
        : [
            ".config/systemd/user/dotfiles-software-update.service",
            ".config/systemd/user/dotfiles-software-update.timer",
          ]),
    ];

    function apply(command: string, args: Array<string>) {
      rmSync(home, { recursive: true, force: true });

      for (const [file, text] of Object.entries({
        ".zshrc": "# >>> mine (managed) >>>\nexport MINE=1\n# <<< mine (managed) <<<\n",
        ".zshenv": "previous\n",
        ".ssh/config": "Host example\n",
        ".claude/settings.json": '{"env":{"KEEP":"1"}}',
        ".config/dotfiles/claude-settings.json": '{"model":"local"}',
      })) {
        const path = join(home, file);
        mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
        writeFileSync(path, text, { mode: 0o600 });
      }

      execFileSync(command, args, { env, timeout: 30_000 });

      return files.map((file) => {
        const path = join(home, file);

        return { file, mode: statSync(path).mode & 0o777, text: readFileSync(path, "utf8") };
      });
    }

    const previous = apply(process.execPath, ["bootstrap/apply-dotfiles.ts", "--profile", "base"]);

    const current = apply(resolve("bootstrap/native/target/release/dotfiles"), [
      "files",
      "apply",
      "base",
    ]);

    assert.deepEqual(current, previous);
  },
);
