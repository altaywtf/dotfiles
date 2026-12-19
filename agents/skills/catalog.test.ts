import { writeLayer } from "../layer-fixture.ts";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, test } from "vite-plus/test";
import { readLayeredSkills, readSkillLock } from "./catalog.ts";

const roots: Array<string> = [];

afterEach(() => roots.splice(0).forEach((root) => rmSync(root, { recursive: true, force: true })));

function fixture() {
  const root = mkdtempSync(join(tmpdir(), "skill-catalog-"));
  roots.push(root);
  mkdirSync(join(root, "agents"), { recursive: true });

  writeLayer(root, "developer", {});

  return root;
}

function manifest(root: string, layer: string, source: string) {
  writeLayer(root, layer, { skills: [{ name: "example", source }] });
}

test("composed skills deduplicate identical declarations and reject conflicting sources", () => {
  const root = fixture();
  manifest(root, "developer", "example/skills");
  manifest(root, "workstation", "example/skills");
  assert.deepEqual(readLayeredSkills(root, "workstation", ["developer", "workstation"]).skills, [
    { name: "example", source: "example/skills" },
  ]);
  manifest(root, "workstation", "example/different");
  assert.throws(
    () => readLayeredSkills(root, "workstation", ["developer", "workstation"]),
    /defined more than once/,
  );
});

test("skill ownership reads reject duplicate entries and unsupported versions", () => {
  const root = fixture();
  const path = join(root, "agents/skills.lock.json");
  assert.equal(readSkillLock(path), undefined);
  const skill = { name: "example", source: "example/skills" };
  writeFileSync(path, JSON.stringify({ version: 1, skills: [skill, skill] }));
  assert.throws(() => readSkillLock(path), /must be unique/);
  writeFileSync(path, JSON.stringify({ version: 2, skills: [skill] }));
  assert.throws(() => readSkillLock(path), /expected version 1/);
});

test("local overlay skills append after profile layers and reject conflicts", () => {
  const root = fixture();
  manifest(root, "developer", "example/skills");
  const path = join(root, "agents/local.json");
  writeFileSync(
    path,
    JSON.stringify({ skills: [{ name: "local-skill", source: "owner/skill-repository" }] }),
    { mode: 0o600 },
  );
  const result = readLayeredSkills(root, "developer", ["developer"]);
  assert.deepEqual(result.layers, ["developer", "local"]);
  assert.equal(result.localPath, path);
  assert.deepEqual(result.skills, [
    { name: "example", source: "example/skills" },
    { name: "local-skill", source: "owner/skill-repository" },
  ]);

  writeFileSync(path, '{"skills":[{"source":"example/skills","name":"example"}]}');
  assert.deepEqual(readLayeredSkills(root, "developer", ["developer"]).skills, [
    { name: "example", source: "example/skills" },
  ]);

  writeFileSync(path, JSON.stringify({ skills: [{ name: "example", source: "example/other" }] }));
  assert.throws(
    () => readLayeredSkills(root, "developer", ["developer"]),
    /example is defined more than once \(example\/skills and example\/other\)/,
  );

  writeFileSync(path, JSON.stringify({ skills: [{ name: "broken" }] }));
  assert.throws(
    () => readLayeredSkills(root, "developer", ["developer"]),
    /Invalid local agent overlay at .*expected non-empty name\/source strings/,
  );

  writeFileSync(path, JSON.stringify({ mcps: [] }));
  const skillsOnlyLayers = readLayeredSkills(root, "developer", ["developer"]);
  assert.deepEqual(skillsOnlyLayers.layers, ["developer"]);
  assert.equal(skillsOnlyLayers.localPath, undefined);
  writeFileSync(path, '{"skills":[]}');
  assert.deepEqual(readLayeredSkills(root, "developer", ["developer"]).localNames, []);
});

test("manifests reject a source that is neither owner/repository nor an HTTPS URL", () => {
  for (const source of ["skills", "owner/repo name", "http://example.test/skills"]) {
    const root = fixture();
    manifest(root, "developer", source);
    assert.throws(
      () => readLayeredSkills(root, "developer", ["developer"]),
      /source must be owner\/repository or an HTTPS URL/,
    );
  }
});
