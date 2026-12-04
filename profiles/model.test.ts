import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test } from "vite-plus/test";

import { parseProfileModel, readProfileModel, requireProfile } from "./model.ts";
import { Schema } from "effect";

const repoRoot = resolve(import.meta.dirname, "..");
const modelPath = join(repoRoot, "chezmoi/.chezmoidata/profiles.json");
const sourceDir = join(repoRoot, "chezmoi");

const profileNames = [
  "devbox",
  "developer",
  "personal-devbox",
  "personal-workstation",
  "workstation",
];

type RawProfile = Record<string, Schema.Json> & { capabilities: Record<string, Schema.Json> };

type RawModel = Record<string, Schema.Json> & { profiles: Record<string, RawProfile> };

const JsonRecord = Schema.Record(Schema.String, Schema.Json);

const isRawDocument = Schema.is(
  Schema.Struct({
    profileModel: Schema.StructWithRest(
      Schema.Struct({
        profiles: Schema.Record(
          Schema.String,
          Schema.StructWithRest(Schema.Struct({ capabilities: JsonRecord }), [JsonRecord]),
        ),
      }),
      [JsonRecord],
    ),
  }),
);

function rawModel(): RawModel {
  const document: unknown = JSON.parse(readFileSync(modelPath, "utf8"));
  assert.ok(isRawDocument(document));

  return document.profileModel;
}

function renderProfile(profile: string, profileData?: string) {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-profile-render-"));
  let source = sourceDir;

  if (profileData !== undefined) {
    source = join(root, "source");
    mkdirSync(join(source, ".chezmoidata"), { recursive: true });
    mkdirSync(join(source, ".chezmoitemplates"));
    writeFileSync(join(source, ".chezmoidata/profiles.json"), profileData);
    writeFileSync(
      join(source, ".chezmoitemplates/profile"),
      readFileSync(join(sourceDir, ".chezmoitemplates/profile")),
    );
  }

  mkdirSync(join(root, "home"));
  mkdirSync(join(root, "tmp"));

  const result = spawnSync(
    "chezmoi",
    [
      "--source",
      source,
      "--override-data",
      JSON.stringify({ dotfilesProfile: profile }),
      "execute-template",
      '{{ includeTemplate "profile" . }}',
    ],
    {
      cwd: repoRoot,
      encoding: "utf8",
      env: {
        ...process.env,
        HOME: join(root, "home"),
        XDG_CONFIG_HOME: join(root, "xdg/config"),
        XDG_CACHE_HOME: join(root, "xdg/cache"),
        TMPDIR: join(root, "tmp"),
        NO_COLOR: "1",
      },
    },
  );

  rmSync(root, { recursive: true, force: true });

  return result;
}

test("profile options keep project roots on and local skill sync on the workstation only", () => {
  const model = readProfileModel(modelPath);

  for (const profile of profileNames) {
    const options = model.profiles[profile].options;
    assert.equal(options["project-roots"], true);
    assert.equal(options["grok-build"]["sync-local-skills"], profile === "workstation");
  }
});

test("canonical model covers every profile and renders through chezmoi", () => {
  const model = readProfileModel(modelPath);
  assert.deepEqual(Object.keys(model.profiles).sort(), profileNames);

  for (const profile of profileNames) {
    const result = renderProfile(profile);
    assert.equal(result.status, 0, String(result.stderr));
    assert.deepEqual(JSON.parse(String(result.stdout)), model.profiles[profile]);
  }

  const copied = renderProfile("workstation", JSON.stringify({ profileModel: rawModel() }));
  assert.equal(copied.status, 0, copied.stderr);
});

const workstation = (model: RawModel) => model.profiles.workstation;
const capabilities = (model: RawModel) => workstation(model).capabilities;

const invalidModels: Array<[string, (model: RawModel) => void, RegExp?]> = [
  ["unsupported version", (model) => (model.version = 1), /Expected 2/],
  ["missing options", (model) => delete workstation(model).options, /Missing key/],
  [
    "unknown option",
    (model) => {
      workstation(model).options = { extra: true };
    },
    /excess property/,
  ],
  ["missing key", (model) => delete capabilities(model).devbox, /Missing key/],
  ["wrong type", (model) => (capabilities(model).devbox = "yes"), /Expected boolean/],
  [
    "leftover runtimeGroup",
    (model) => (workstation(model).runtimeGroup = "developer"),
    /Expected no excess property/,
  ],
  [
    "leftover developer capability",
    (model) => (capabilities(model).developer = true),
    /Expected no excess property/,
  ],
  [
    "missing runtime step",
    (model) =>
      (workstation(model).installSteps = [
        "apply-dotfiles",
        "trust-agent-worktrees",
        "configure-codex",
      ]),
    /install-runtimes/,
  ],
  [
    "empty agent layers",
    (model) => (workstation(model).agentLayers = []),
    /must include developer/,
  ],
  [
    "duplicate agent layers",
    (model) => (workstation(model).agentLayers = ["developer", "developer"]),
  ],
  ["agent layers without developer", (model) => (workstation(model).agentLayers = ["workstation"])],
  ...(
    [
      null,
      "example",
      ["example"],
      [{ packageType: "tap", name: "example/tap" }],
      [{ packageType: "cask", name: "" }],
      [{ packageType: "cask", name: "example", extra: true }],
    ] as const
  ).map((externalHomebrew): [string, (model: RawModel) => void] => [
    `external Homebrew ${JSON.stringify(externalHomebrew)}`,
    (model) => (workstation(model).externalHomebrew = externalHomebrew),
  ]),
];

test.each(invalidModels)(
  "TypeScript and chezmoi both reject %s",
  (_name, mutate, message = /./) => {
    const model = rawModel();
    mutate(model);
    assert.throws(() => parseProfileModel(JSON.stringify({ profileModel: model })), message);
    const rendered = renderProfile("workstation", JSON.stringify({ profileModel: model }));
    assert.notEqual(rendered.status, 0);
    assert.match(rendered.stderr, /error calling fail/);
  },
);

test("both consumers reject malformed JSON and unknown profiles", () => {
  assert.throws(() => parseProfileModel('{"profileModel":'), /not valid JSON/);
  const model = readProfileModel(modelPath);
  assert.throws(() => requireProfile(model, "unknown"), /unknown profile/);
  assert.throws(() => requireProfile(model, "constructor"), /unknown profile/);
  assert.notEqual(renderProfile("unknown").status, 0);

  assert.notEqual(renderProfile("workstation", '{"profileModel":').status, 0);
});
