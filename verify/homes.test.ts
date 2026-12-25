import assert from "node:assert/strict";
import { cpSync, lstatSync, mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test, type TestContext } from "vite-plus/test";
import { readProfileModel } from "../profiles/model.ts";
import { runApply } from "./home-fixture.ts";

const repoRoot = resolve(import.meta.dirname, "..");
const profiles = Object.keys(readProfileModel(join(repoRoot, "profiles/profiles.json")).profiles);

function temporaryRoot(t: TestContext) {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-homes-"));
  t.onTestFinished(() => rmSync(root, { recursive: true, force: true }));

  return root;
}

function filesReferencing(directory: string, needle: string): Array<string> {
  return readdirSync(directory, { recursive: true, encoding: "utf8" })
    .map((entry) => join(directory, entry))
    .filter((path) => lstatSync(path).isFile() && readFileSync(path, "utf8").includes(needle));
}

test.for(profiles)("%s applies in a disposable home", (profile, t) =>
  runApply(profile, temporaryRoot(t)),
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
