import assert from "node:assert/strict";
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test, type TestContext } from "vite-plus/test";
import { profiles, requireProfile } from "../profiles/model.ts";
import { readLayeredPlugins } from "./plugins/catalog.ts";
import { readLayeredMcps } from "./mcps/catalog.ts";
import { writeLayer } from "./layer-fixture.ts";

const readers = [readLayeredPlugins, readLayeredMcps] as const;

function fixture(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), "agent-layers-"));
  t.onTestFinished(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, "agents"));

  return { root, path: join(root, "agents/layers.json") };
}

const plugin = (name: string) => ({
  marketplace: "example/kit",
  marketplaceId: "example",
  name,
  harnesses: ["claude"],
});

test("a profile reads its own layers in order, and personal entries only when selected", (t) => {
  const { root } = fixture(t);

  for (const layer of ["base", "workstation", "devbox", "personal"]) {
    writeLayer(root, layer, { plugins: [plugin(layer)] });
  }

  for (const [profile, layers] of [
    ["base", ["base"]],
    ["base personal", ["base", "personal"]],
    ["devbox", ["base", "devbox"]],
    ["devbox managed", ["base", "devbox"]],
    ["devbox personal", ["base", "devbox", "personal"]],
    ["workstation", ["base", "workstation"]],
    ["workstation personal", ["base", "workstation", "personal"]],
  ] as const) {
    assert.deepEqual(readLayeredPlugins(root, profile, requireProfile(profile).agentLayers), {
      layers,
      plugins: layers.map(plugin),
    });
  }
});

test("every profile resolves the tracked catalog with the shared rules plugin", () => {
  const repoRoot = join(import.meta.dirname, "..");

  for (const [profile, { agentLayers }] of Object.entries(profiles)) {
    if (profile === "agent") {
      for (const read of readers) {
        assert.throws(() => read(repoRoot, profile, agentLayers), /does not manage/);
      }

      continue;
    }

    const { plugins } = readLayeredPlugins(repoRoot, profile, agentLayers);
    assert.deepEqual(
      plugins.filter(({ name }) => name === "ops").map(({ marketplaceId }) => marketplaceId),
      agentLayers.includes("personal") ? ["altay-personal"] : [],
      profile,
    );
    assert.deepEqual(
      plugins.filter(({ name }) => name === "ffss" || name === "taste"),
      [
        {
          name: "ffss",
          marketplace: "altaywtf/ffss",
          marketplaceId: "altaywtf-ffss",
          harnesses: ["claude", "codex", "opencode"],
        },
      ],
      profile,
    );
    readLayeredMcps(repoRoot, profile, agentLayers, repoRoot);
  }
});

test("each reader rejects malformed or unknown sections even outside the selection", (t) => {
  const { root, path } = fixture(t);

  for (const [extra, error] of [
    [{}, /layers\.json: personal: Missing key/],
    [{ personal: null }, /layers\.json: personal: expected an object/],
    [{ personal: {}, unknown: {} }, /unsupported layers/],
    [{ personal: { typo: [] } }, /personal: unsupported keys typo/],
    [{ personal: { plugins: null } }, /personal\.plugins: expected a plugins array/],
    [{ personal: { skills: [] } }, /personal: unsupported keys skills/],
    [
      { personal: { mcps: [{ name: "test", url: "http://example.test" }] } },
      /personal\.mcps: test url must use https/,
    ],
  ] as const) {
    writeFileSync(path, JSON.stringify({ base: {}, workstation: {}, devbox: {}, ...extra }));

    for (const read of readers) {
      assert.throws(() => read(root, "base", ["base"]), error);
    }
  }
});

test("only explicit local categories claim ownership, including empty arrays", (t) => {
  const { root, path } = fixture(t);
  copyFileSync(join(import.meta.dirname, "layers.json"), path);
  const localPath = join(root, "agents/local.json");

  for (const read of readers) {
    writeFileSync(localPath, "{}", { mode: 0o600 });
    const tracked = read(root, "base", ["base"]);
    assert.deepEqual(tracked.layers, ["base"]);
    assert.equal(tracked.localPath, undefined);
    assert.equal(tracked.localNames, "preserve");
    writeFileSync(localPath, '{"plugins":[],"mcps":[],"skills":[]}');
    assert.deepEqual(read(root, "base", ["base"]), {
      ...tracked,
      layers: ["base", "local"],
      localPath,
      localNames: [],
    });
  }
});
