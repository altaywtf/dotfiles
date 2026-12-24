import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Schema } from "effect";
import { afterEach, test } from "vite-plus/test";

import { HARNESSES } from "../harness.ts";
import { writeLayer } from "../layer-fixture.ts";
import { personalMcps, readLayeredMcps } from "./catalog.ts";

const temporaryDirectories: Array<string> = [];
const fixtureSharedMcps = [{ name: "shared-mcp", url: "https://mcp.fixture.test/mcp" }];

afterEach(() => {
  for (const path of temporaryDirectories.splice(0)) {
    rmSync(path, { force: true, recursive: true });
  }
});

type Fixture = { repoDir: string };

function createFixture(): Fixture {
  const repoDir = mkdtempSync(join(tmpdir(), "dotfiles-mcp-catalog-"));
  temporaryDirectories.push(repoDir);
  mkdirSync(join(repoDir, "agents"), { recursive: true });
  writeManifest(repoDir, "base", fixtureSharedMcps);

  return { repoDir };
}

function writeManifest(repoDir: string, layer: string, mcps: Schema.Json): void {
  writeLayer(repoDir, layer, { mcps });
}

test("defaults a manifest entry to every harness", () => {
  const { repoDir } = createFixture();
  const mcps = readLayeredMcps(repoDir, "base", ["base"]).mcps;

  assert.equal(mcps.length, 1);
  assert.deepEqual(mcps[0]?.harnesses, HARNESSES);
});

const url = "https://mcp.fixture.test/mcp";

test.each([
  ["a non-https url", [{ name: "one", url: "http://mcp.fixture.test/mcp" }], /url must use https/],
  ["a malformed url", [{ name: "one", url: "not-a-url" }], /url is not a URL/],
  ["an unsafe name", [{ name: "../escape", url }], /expected safe MCP name and url strings/],
  ["a reserved name", [{ name: "__proto__", url }], /expected safe MCP name and url strings/],
  [
    "a duplicate name",
    [
      { name: "one", url },
      { name: "one", url },
    ],
    /defined more than once/,
  ],
  [
    "an unknown harness",
    [{ name: "one", url, harnesses: ["windsurf"] }],
    /harnesses must be a unique/,
  ],
  [
    "a headers helper for Codex",
    [{ name: "one", url, headersHelper: "/opt/helper" }],
    /headersHelper needs harnesses \["claude"\]/,
  ],
  [
    "a relative headers helper",
    [{ name: "one", url, harnesses: ["claude"], headersHelper: "bin/helper" }],
    /headersHelper must be an absolute or ~\/ path/,
  ],
  [
    "an oauth client ID with unsafe characters",
    [{ name: "one", url, oauth: { clientId: "a b", callbackPort: 8080 } }],
    /oauth clientId must match/,
  ],
  [
    "a privileged oauth callback port",
    [{ name: "one", url, oauth: { clientId: "abc", callbackPort: 80 } }],
    /oauth callbackPort must be an integer from 1024 to 65535/,
  ],
  [
    "an out-of-range oauth callback port",
    [{ name: "one", url, oauth: { clientId: "abc", callbackPort: 65_536 } }],
    /oauth callbackPort must be an integer from 1024 to 65535/,
  ],
  [
    "a fractional oauth callback port",
    [{ name: "one", url, oauth: { clientId: "abc", callbackPort: 8080.5 } }],
    /oauth callbackPort must be an integer from 1024 to 65535/,
  ],
  [
    "an unknown oauth key",
    [{ name: "one", url, oauth: { clientId: "abc", callbackPort: 8080, clientSecret: "s" } }],
    /oauth has unsupported keys clientSecret/,
  ],
  ["a non-object oauth", [{ name: "one", url, oauth: "abc" }], /oauth must be an object/],
  [
    "both oauth and a headers helper",
    [
      {
        name: "one",
        url,
        harnesses: ["claude"],
        headersHelper: "/opt/helper",
        oauth: { clientId: "abc", callbackPort: 8080 },
      },
    ],
    /cannot set both oauth and headersHelper/,
  ],
])("rejects a manifest with %s", (_case, mcps, message) => {
  const { repoDir } = createFixture();
  writeManifest(repoDir, "base", mcps);
  assert.throws(() => readLayeredMcps(repoDir, "base", ["base"]).mcps, message);
});

test("rejects a conflicting layered definition and collapses an identical one", () => {
  const { repoDir } = createFixture();
  writeManifest(repoDir, "personal", [
    { name: "shared-mcp", url: "https://other.fixture.test/mcp" },
  ]);
  assert.throws(
    () => readLayeredMcps(repoDir, "workstation personal", ["base", "workstation", "personal"]),
    /shared-mcp is defined more than once/,
  );

  writeManifest(repoDir, "personal", fixtureSharedMcps);

  const { mcps } = readLayeredMcps(
    repoDir,
    "workstation personal",
    ["base", "workstation", "personal"],
    repoDir,
  );

  assert.deepEqual(
    mcps.map((mcp) => mcp.name),
    ["shared-mcp"],
  );
});

test("personal profiles get Paper only when installed", () => {
  const { repoDir: home } = createFixture();
  const profiles = ["base personal", "workstation personal", "devbox personal"];

  for (const profile of profiles) {
    assert.deepEqual(personalMcps(profile, home), []);
  }

  mkdirSync(join(home, ".paper/bin"), { recursive: true });
  writeFileSync(join(home, ".paper/bin/paper"), "");

  for (const profile of profiles) {
    assert.equal(personalMcps(profile, home)[0]?.name, "paper");
  }

  assert.deepEqual(personalMcps("base", home), []);
});

test("local overlay mcps append after profile layers and reject conflicts", () => {
  const { repoDir } = createFixture();
  const path = join(repoDir, "agents", "local.json");
  writeFileSync(
    path,
    JSON.stringify({
      mcps: [{ name: "local-mcp", url: "https://local.fixture.test/mcp", harnesses: ["claude"] }],
    }),
    { mode: 0o600 },
  );
  const result = readLayeredMcps(repoDir, "base", ["base"]);
  assert.deepEqual(result.layers, ["base", "local"]);
  assert.equal(result.localPath, path);
  assert.deepEqual(
    result.mcps.map((mcp) => [mcp.name, mcp.harnesses]),
    [
      ["shared-mcp", HARNESSES],
      ["local-mcp", ["claude"]],
    ],
  );

  writeFileSync(
    path,
    JSON.stringify({ mcps: [{ name: "shared-mcp", url: "https://other.fixture.test/mcp" }] }),
  );
  assert.throws(
    () => readLayeredMcps(repoDir, "base", ["base"]),
    /shared-mcp is defined more than once/,
  );

  writeFileSync(
    path,
    JSON.stringify({ mcps: [{ name: "local-mcp", url: "http://local.fixture.test/mcp" }] }),
  );
  assert.throws(
    () => readLayeredMcps(repoDir, "base", ["base"]),
    /agents\/local\.json: local-mcp url must use https/,
  );
});
