import assert from "node:assert/strict";
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test, type TestContext } from "vite-plus/test";
import { readProfileModel } from "../profiles/model.ts";
import { readLayeredPlugins } from "./plugins.ts";
import { readLayeredMcps } from "./mcps/catalog.ts";
import { readLayeredSkills } from "./skills/catalog.ts";
import { readLayers } from "./layers.ts";

function fixture(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), "agent-layers-"));
  t.onTestFinished(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, "agents"));

  return { root, path: join(root, "agents/layers.json") };
}

test("the tracked catalog resolves each profile without local settings", (t) => {
  const { root, path } = fixture(t);
  copyFileSync(join(import.meta.dirname, "layers.json"), path);

  const model = readProfileModel(
    join(import.meta.dirname, "../chezmoi/.chezmoidata/profiles.json"),
  );

  const catalog = readLayers(root);
  const shared = catalog.plugins.get("developer") ?? [];
  const extras = catalog.plugins.get("personal") ?? [];
  assert.deepEqual(
    shared.map((plugin) => plugin.name),
    ["ffss"],
  );
  assert.ok(extras.length > 0);

  for (const [name, profile] of Object.entries(model.profiles)) {
    const layers = profile.agentLayers;

    if (name === "agent") {
      assert.deepEqual(layers, []);

      for (const resolve of [readLayeredPlugins, readLayeredSkills, readLayeredMcps]) {
        assert.throws(() => resolve(root, name, layers), /does not manage/);
      }

      continue;
    }

    const personal = profile.capabilities.personal;
    assert.deepEqual(
      readLayeredPlugins(root, name, layers).plugins,
      personal ? [...shared, ...extras] : shared,
    );
    assert.deepEqual(readLayeredSkills(root, name, layers).skills, []);
    assert.deepEqual(
      readLayeredMcps(root, name, layers, root).mcps.map((mcp) => mcp.name),
      personal ? ["paper"] : [],
    );
  }
});

test("skills reject malformed or unknown sections even outside the selection", (t) => {
  const { root, path } = fixture(t);

  for (const [extra, error] of [
    [{}, /Invalid agent catalog/],
    [{ personal: null }, /Invalid agent catalog/],
    [{ personal: {}, unknown: {} }, /unsupported layers/],
    [{ personal: { typo: [] } }, /unsupported keys/],
    [{ personal: { plugins: null } }, /expected a plugins array/],
    [{ personal: { skills: [{ name: "invalid" }] } }, /Invalid skills manifest/],
    [{ personal: { mcps: [{ name: "test", url: "http://example.test" }] } }, /url must use https/],
  ] as const) {
    writeFileSync(path, JSON.stringify({ developer: {}, workstation: {}, devbox: {}, ...extra }));
    assert.throws(() => readLayeredSkills(root, "developer", ["developer"]), error);
  }
});
