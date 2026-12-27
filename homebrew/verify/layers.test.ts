import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Effect } from "effect";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFile, mkdir, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test } from "vite-plus/test";
import { profiles } from "../../profiles/model.ts";
import { composeBrewfile, removeComposedBrewfile } from "../homebrew.ts";

const repoRoot = resolve(import.meta.dirname, "../..");

const evaluator = `require "json"
entries = []
%w[brew cask tap].each do |kind|
  define_singleton_method(kind) { |name, **options| entries << [kind, name, options] }
end
ARGV.each { |path| load path }
puts entries.uniq.map { |entry| JSON.generate(entry) }.sort
`;

function evaluate(files: ReadonlyArray<string>): Array<string> {
  const result = spawnSync("ruby", ["-e", evaluator, ...files], {
    encoding: "utf8",
    env: { ...process.env, HOMEBREW_BUNDLE_DOTFILES_PROFILE: undefined },
  });

  assert.equal(result.status, 0, result.stderr || result.error?.message || "ruby failed");

  return result.stdout.trim().split("\n").filter(Boolean);
}

for (const [profile, { brewfiles: layers }] of Object.entries(profiles)) {
  test(`${profile} evaluates standalone and preserves its package set when composed`, async () => {
    const root = await mkdtemp(join(tmpdir(), "dotfiles-homebrew-layers-"));

    try {
      for (const layer of layers) {
        await mkdir(dirname(join(root, layer)), { recursive: true });
        await copyFile(join(repoRoot, layer), join(root, layer));
      }

      const entries = evaluate(layers.map((layer) => join(root, layer)));
      const desktop = evaluate([join(repoRoot, "homebrew/Brewfile.personal-workstation")]);
      const slopwake = entries.filter((entry) => entry.includes('/slopwake"'));
      assert.equal(slopwake.length, profile.startsWith("workstation") ? 1 : 0, profile);

      if (slopwake.length) {
        assert.match(slopwake[0], /"trusted":true/);
      }

      for (const name of ["ghostty", "helium-browser", "duti"]) {
        assert.equal(
          entries.some((entry) => entry.includes(`"${name}"`)),
          profile.startsWith("workstation") || profile.startsWith("devbox"),
          `${profile}: ${name}`,
        );
      }

      for (const entry of desktop) {
        assert.equal(
          entries.includes(entry),
          profile === "workstation personal",
          `${profile}: ${entry}`,
        );
      }

      await Effect.runPromise(
        Effect.gen(function* () {
          const composed = yield* composeBrewfile(root, layers);

          try {
            assert.deepEqual(evaluate([composed]), entries);
          } finally {
            yield* removeComposedBrewfile(root, composed);
          }
        }).pipe(Effect.provide(nodeServices)),
      );
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });
}
