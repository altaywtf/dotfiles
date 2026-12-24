import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test } from "vite-plus/test";
import type { TestContext } from "vite-plus/test";

const script = resolve(import.meta.dirname, "apply-dotfiles.ts");

function applyFixture(t: TestContext, prefix: string, tool: string, shim: string) {
  const root = mkdtempSync(join(tmpdir(), prefix));
  t.onTestFinished(() => rmSync(root, { recursive: true, force: true }));
  const bin = join(root, "bin");
  const home = join(root, "home");
  mkdirSync(bin);
  mkdirSync(home, { recursive: true });
  writeFileSync(join(bin, tool), shim, { mode: 0o755 });

  const env = {
    HOME: home,
    PATH: [bin, dirname(process.execPath), "/usr/bin", "/bin"].join(":"),
  };

  return { root, env };
}

for (const staleShim of [false, true]) {
  test(`provisions chezmoi through mise when ${staleShim ? "its shim has no version" : "it is missing"}`, (t) => {
    const { root, env } = applyFixture(
      t,
      "dotfiles-apply-provision-",
      "mise",
      "#!/bin/sh\nprintf 'mise ERROR fixture download failed\\n' >&2\nexit 1\n",
    );

    if (staleShim) {
      writeFileSync(
        join(root, "bin/chezmoi"),
        "#!/bin/sh\nprintf 'mise ERROR No version is set for shim: chezmoi\\n' >&2\nexit 1\n",
        { mode: 0o755 },
      );
    }

    const result = spawnSync(process.execPath, [script, "--profile", "base"], {
      encoding: "utf8",
      env,
    });

    assert.equal(result.status, 1, result.stderr);
    assert.match(
      result.stderr,
      /FAILED: cannot provision chezmoi@\S+ through mise \(exit 1\): mise ERROR fixture download failed/,
    );
  });
}

test("a failed chezmoi query reports its stderr", (t) => {
  const { env } = applyFixture(
    t,
    "dotfiles-apply-chezmoi-",
    "chezmoi",
    "#!/bin/sh\n[ \"$1\" = --version ] && exit 0\nprintf 'chezmoi: fixture template error\\n' >&2\nexit 1\n",
  );

  const result = spawnSync(process.execPath, [script, "--profile", "base"], {
    encoding: "utf8",
    env,
  });

  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /FAILED: chezmoi managed exited 1: chezmoi: fixture template error/);
});

test("chezmoi applies with a 022 umask whatever the caller's", (t) => {
  const { root, env } = applyFixture(
    t,
    "dotfiles-apply-umask-",
    "chezmoi",
    `#!/bin/sh\nfor arg; do [ "$arg" = apply ] && { umask > "$HOME/../umask"; exit 1; }; done\nexit 0\n`,
  );

  const result = spawnSync(
    "/bin/sh",
    ["-c", 'umask 002; exec "$@"', "sh", process.execPath, script, "--profile", "base"],
    { encoding: "utf8", env },
  );

  assert.match(result.stderr, /FAILED: chezmoi exited 1/);
  assert.equal(readFileSync(join(root, "umask"), "utf8").trim(), "0022");
});
