import assert from "node:assert/strict";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Schema } from "effect";
import { test, type TestContext } from "vite-plus/test";
import { readProfileModel } from "../profiles/model.ts";
import { readLayeredPlugins } from "./plugins.ts";
import { readLayeredMcps } from "./mcps/catalog.ts";
import { readLayeredSkills } from "./skills/catalog.ts";

const readers = [readLayeredPlugins, readLayeredSkills, readLayeredMcps] as const;

const Plugins = Schema.Struct({
  plugins: Schema.Array(
    Schema.Struct({
      marketplace: Schema.String,
      name: Schema.String,
      harnesses: Schema.Array(Schema.String),
    }),
  ),
});

const RawCatalog = Schema.fromJsonString(Schema.Struct({ developer: Plugins, personal: Plugins }));

function fixture(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), "agent-layers-"));
  t.onTestFinished(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, "agents"));

  return { root, path: join(root, "agents/layers.json") };
}

test("the tracked catalog resolves each profile without local settings", (t) => {
  const { root, path } = fixture(t);
  copyFileSync(join(import.meta.dirname, "layers.json"), path);
  const raw = Schema.decodeSync(RawCatalog)(readFileSync(path, "utf8"));

  const model = readProfileModel(
    join(import.meta.dirname, "../chezmoi/.chezmoidata/profiles.json"),
  );

  for (const [name, profile] of Object.entries(model.profiles)) {
    const layers = profile.agentLayers;

    if (name === "agent") {
      assert.deepEqual(layers, []);

      for (const resolve of readers) {
        assert.throws(() => resolve(root, name, layers), /does not manage/);
      }

      continue;
    }

    const { personal, workstation, devbox } = profile.capabilities;

    const expected = [
      "developer",
      ...(workstation ? ["workstation"] : []),
      ...(devbox ? ["devbox"] : []),
      ...(personal ? ["personal"] : []),
    ];

    const plugins = [...raw.developer.plugins, ...(personal ? raw.personal.plugins : [])].map(
      (plugin) => ({ ...plugin, marketplaceId: plugin.marketplace.split("/")[1] }),
    );

    assert.deepEqual(readLayeredPlugins(root, name, layers), { layers: expected, plugins });
    assert.deepEqual(readLayeredSkills(root, name, layers), { layers: expected, skills: [] });
    assert.deepEqual(readLayeredMcps(root, name, layers, root), {
      layers: expected,
      mcps: personal
        ? [
            {
              name: "paper",
              command: [join(root, ".paper/bin/paper"), "mcp"],
              harnesses: ["claude", "codex", "antigravity"],
            },
          ]
        : [],
    });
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
    [{ personal: { skills: [{ name: "invalid" }] } }, /personal\.skills: expected non-empty/],
    [
      { personal: { mcps: [{ name: "test", url: "http://example.test" }] } },
      /personal\.mcps: test url must use https/,
    ],
  ] as const) {
    writeFileSync(path, JSON.stringify({ developer: {}, workstation: {}, devbox: {}, ...extra }));

    for (const read of readers) {
      assert.throws(() => read(root, "developer", ["developer"]), error);
    }
  }
});

test("only explicit local categories claim ownership, including empty arrays", (t) => {
  const { root, path } = fixture(t);
  copyFileSync(join(import.meta.dirname, "layers.json"), path);
  const localPath = join(root, "agents/local.json");

  for (const read of readers) {
    writeFileSync(localPath, "{}", { mode: 0o600 });
    const tracked = read(root, "developer", ["developer"]);
    assert.deepEqual(tracked.layers, ["developer"]);
    assert.equal(tracked.localPath, undefined);
    assert.equal(tracked.localNames, undefined);
    writeFileSync(localPath, '{"plugins":[],"mcps":[],"skills":[]}');
    assert.deepEqual(read(root, "developer", ["developer"]), {
      ...tracked,
      layers: ["developer", "local"],
      localPath,
      localNames: [],
    });
  }
});
