import assert from "node:assert/strict";
import { cpSync, lstatSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";
import { test } from "vite-plus/test";
import { selections } from "../profiles/selection.ts";
import { runApply, temporaryRoot } from "./home-fixture.ts";

const repoRoot = resolve(import.meta.dirname, "..");

function filesReferencing(directory: string, needle: string): Array<string> {
  return readdirSync(directory, { recursive: true, encoding: "utf8" })
    .map((entry) => join(directory, entry))
    .filter((path) => lstatSync(path).isFile() && readFileSync(path, "utf8").includes(needle));
}

test.for(selections)(
  "%s applies only its managed files in a disposable home",
  async (profile, t) => {
    const home = await runApply(profile, temporaryRoot(t));

    const installed = (path: string) =>
      lstatSync(join(home, path), { throwIfNoEntry: false }) !== undefined;

    if (profile === "agent") {
      assert.equal(installed(".gitconfig"), false);
      assert.equal(installed(".agents"), false);
      assert.equal(installed(".zshrc"), false);

      return;
    }

    const mise = readFileSync(join(home, ".config/mise/config.toml"), "utf8");
    assert.match(mise, /^"github:anomalyco\/tear" = /m);
    assert.equal(/^"github:anomalyco\/opencode" =/m.test(mise), profile.startsWith("devbox"));

    const linuxTools =
      process.platform === "linux" && process.arch === "x64" && profile === "devbox personal";

    for (const tool of ["openclaw/crabbox", "putdotio/homebrew-tap", "putdotio/putio-cli"]) {
      assert.equal(mise.includes(`"github:${tool}"`), linuxTools, tool);
    }

    const ghostty = "Library/Application Support/com.mitchellh.ghostty/config";
    assert.equal(
      installed(ghostty),
      process.platform === "darwin" &&
        (profile.startsWith("workstation") || profile.startsWith("devbox")),
    );

    const personalDesktop =
      process.platform === "darwin" &&
      ["devbox personal", "workstation personal"].includes(profile);

    if (installed(ghostty)) {
      const family = personalDesktop ? "OpenMono Nerd" : "Berkeley Mono Variable";
      assert.ok(
        readFileSync(join(home, ghostty), "utf8").includes(
          `font-family = ${family}\nfont-family = Menlo\nfont-size = 16`,
        ),
      );
    }

    const loginAgent = "Library/LaunchAgents/local.dotfiles.opencode.plist";
    assert.equal(
      installed(loginAgent),
      process.platform === "darwin" &&
        ["devbox personal", "workstation personal"].includes(profile),
    );

    if (installed(loginAgent)) {
      const plist = readFileSync(join(home, loginAgent), "utf8");

      const label =
        profile === "devbox personal"
          ? "local.dotfiles.opencode.devbox"
          : "local.dotfiles.opencode";

      assert.ok(plist.includes(`<string>${label}</string>`));

      if (profile === "devbox personal") {
        assert.ok(
          plist.includes(
            `${home}/.local/share/mise/installs/github-anomalyco-opencode/global/opencode</string>`,
          ),
        );
      }
    }

    assert.equal(
      installed(".config/systemd/user/dotfiles-opencode.service"),
      process.platform === "linux" && ["devbox", "devbox personal"].includes(profile),
    );

    for (const unit of ["service", "timer"]) {
      assert.equal(
        installed(`.config/systemd/user/dotfiles-software-update.${unit}`),
        process.platform === "linux" && profile !== "devbox managed",
      );
    }
  },
);

test("a temporary source leaves no reference to its checkout", async (t) => {
  const root = temporaryRoot(t);
  const checkout = join(root, "checkout");
  const source = join(checkout, "chezmoi");
  cpSync(join(repoRoot, "chezmoi"), source, { recursive: true });
  await runApply("devbox", join(root, "persistent"), { source });
  assert.notDeepEqual(filesReferencing(join(root, "persistent/home"), checkout), []);
  await runApply("devbox", join(root, "scoped"), { source, temporarySource: true });
  rmSync(checkout, { recursive: true });
  assert.deepEqual(filesReferencing(join(root, "scoped/home"), checkout), []);
});
