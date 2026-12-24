import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "vite-plus/test";
import { Predicate, Schema } from "effect";

const read = (path: string) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const tools = `${read("chezmoi/.chezmoitemplates/mise.toml")}\n${read("chezmoi/.chezmoitemplates/mise-tasks.toml")}`;

const MiseSettings = Schema.fromJsonString(
  Schema.Struct({
    minimum_release_age: Schema.String,
    minimum_release_age_excludes: Schema.Array(Schema.String),
  }),
);

const Renovate = Schema.fromJsonString(
  Schema.Struct({
    packageRules: Schema.Array(
      Schema.Struct({
        groupName: Schema.optionalKey(Schema.String),
        automerge: Schema.optionalKey(Schema.Boolean),
        matchManagers: Schema.optionalKey(Schema.Array(Schema.String)),
        matchFileNames: Schema.optionalKey(Schema.Array(Schema.String)),
        matchDepNames: Schema.optionalKey(Schema.Array(Schema.String)),
        matchPackageNames: Schema.optionalKey(Schema.Array(Schema.String)),
        matchUpdateTypes: Schema.optionalKey(Schema.Array(Schema.String)),
        minimumReleaseAge: Schema.optionalKey(Schema.Json),
        schedule: Schema.optionalKey(Schema.Json),
      }),
    ),
    customManagers: Schema.Array(
      Schema.Struct({
        customType: Schema.String,
        currentValueTemplate: Schema.optionalKey(Schema.String),
        managerFilePatterns: Schema.Array(Schema.String),
        matchStrings: Schema.Array(Schema.String),
        depNameTemplate: Schema.optionalKey(Schema.String),
        datasourceTemplate: Schema.optionalKey(Schema.String),
        versioningTemplate: Schema.optionalKey(Schema.String),
      }),
    ),
  }),
);

const XcodePin = Schema.fromJsonString(
  Schema.Struct({ version: Schema.Finite, release: Schema.String, build: Schema.String }),
);

function miseSettings() {
  const source = read("chezmoi/private_dot_config/mise/config.toml.tmpl");
  const settings = source.slice(source.indexOf("[settings]"), source.indexOf("[settings.github]"));

  const parsed = spawnSync(
    "python3",
    [
      "-c",
      "import sys,tomllib,json; print(json.dumps(tomllib.loads(sys.stdin.read())['settings']))",
    ],
    { input: settings, encoding: "utf8" },
  );

  assert.equal(parsed.status, 0, parsed.stderr);

  return Schema.decodeSync(MiseSettings)(parsed.stdout);
}

test("Renovate extracts skill digests from the tracked catalog only", () => {
  const { customManagers, packageRules } = Schema.decodeSync(Renovate)(read("renovate.json"));
  const path = "agents/layers.json";

  const manager = customManagers.find((m) =>
    m.matchStrings.some(
      (pattern) => pattern.includes("github") && pattern.includes("currentDigest"),
    ),
  );

  assert.ok(manager);
  assert.equal(manager.customType, "regex");
  assert.equal(manager.datasourceTemplate, "git-refs");
  assert.equal(manager.currentValueTemplate, "main");

  const patterns = manager.managerFilePatterns.map((pattern) => {
    assert.match(pattern, /^\/.+\/$/);

    return new RegExp(pattern.slice(1, -1));
  });

  const accepts = (file: string) => patterns.some((pattern) => pattern.test(file));

  assert.ok(accepts(path));
  assert.ok(!accepts("agents/local.json"));
  assert.ok(!accepts("agents/skills/base.json"));
  const depName = "https://github.com/example/skills";
  const currentDigest = "a".repeat(40);

  const catalog = JSON.stringify(
    {
      base: { skills: [{ name: "example", source: `${depName}/tree/${currentDigest}` }] },
      devbox: {},
      workstation: {},
      personal: { skills: [{ name: "unpinned", source: `${depName}/tree/main` }] },
    },
    null,
    2,
  );

  const matches = manager.matchStrings.flatMap((pattern) => [
    ...catalog.matchAll(new RegExp(pattern, "g")),
  ]);

  assert.deepEqual(
    matches.map((match) => ({ ...match.groups })),
    [{ depName, currentDigest }],
  );
  const rule = packageRules.find((item) => item.groupName === "agent skill digests");
  assert.ok(rule);
  assert.deepEqual(rule.matchFileNames, [path]);
  assert.deepEqual(rule.matchManagers, ["custom.regex"]);
  assert.deepEqual(rule.matchUpdateTypes, ["digest"]);
  assert.equal(rule.automerge, true);
});

test("Xcode pin is a dotted release and its build", () => {
  const xcode = Schema.decodeSync(XcodePin)(read("chezmoi/.chezmoidata/xcode.json"));
  assert.equal(xcode.version, 1);
  assert.match(xcode.release, /^\d+\.\d+$/);
  assert.match(xcode.build, /^\d+[A-Z]\d+[a-z]?$/);
});

test("mise package convergence repeats without runtime installs and stops on failure", (t) => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-runtime-packages-"));
  t.onTestFinished(() => rmSync(root, { recursive: true, force: true }));
  const bin = join(root, "bin");
  mkdirSync(bin);
  const task = tools.slice(tools.indexOf('[tasks."dotfiles:runtime-packages"]'));
  assert.ok(task.startsWith("[tasks."));
  writeFileSync(join(root, "mise.toml"), task);
  writeFileSync(join(root, "global.toml"), "");
  const log = join(root, "commands");

  for (const name of ["npm", "python", "playwright-cli"]) {
    writeFileSync(
      join(bin, name),
      `#!/bin/sh\nprintf '%s\\n' "${name}${name === "playwright-cli" ? " $*" : ""}" >> "$TEST_LOG"\n[ '${name}' != "\${TEST_FAIL:-}" ]\n`,
      { mode: 0o755 },
    );
  }

  const run = (failure = "") =>
    spawnSync("mise", ["run", "dotfiles:runtime-packages"], {
      cwd: root,
      encoding: "utf8",
      env: {
        ...process.env,
        PATH: `${bin}:${process.env.PATH}`,
        MISE_GLOBAL_CONFIG_FILE: join(root, "global.toml"),
        MISE_CONFIG_DIR: join(root, "config"),
        MISE_TRUSTED_CONFIG_PATHS: root,
        TEST_LOG: log,
        TEST_FAIL: failure,
      },
    });

  for (let i = 0; i < 2; i++) {
    const result = run();
    assert.equal(result.status, 0, result.stderr);
  }

  assert.equal(
    readFileSync(log, "utf8"),
    "npm\npython\nplaywright-cli install-browser chromium --only-shell\n".repeat(2),
  );
  writeFileSync(log, "");
  assert.notEqual(run("npm").status, 0);
  assert.equal(readFileSync(log, "utf8"), "npm\n");
});

test("mise accepts immediate CLI, Blood and shared Node and Python updates", () => {
  const mise = miseSettings();
  const renovate = Schema.decodeSync(Renovate)(read("renovate.json"));

  const cliRule = renovate.packageRules.find(
    (rule) => rule.groupName === "mise CLI patch and minor",
  );

  assert.ok(cliRule);
  assert.ok(cliRule.matchDepNames);
  assert.ok(cliRule.matchDepNames.includes("github:anomalyco/blood"));
  assert.notEqual(cliRule.automerge, false);
  assert.deepEqual(
    new Set(mise.minimum_release_age_excludes),
    new Set(["node", "python", ...cliRule.matchDepNames]),
  );
  assert.equal(mise.minimum_release_age, "1d");
  assert.equal(cliRule.minimumReleaseAge, null);
  assert.deepEqual(cliRule.matchUpdateTypes, ["patch", "minor", "pin"]);

  for (const tool of ["bun", "java", "ruby", "go", "uv", "pnpm", "npm:@playwright/cli"]) {
    assert.ok(!mise.minimum_release_age_excludes.includes(tool), `${tool} retains its age gate`);
  }
});

const matches = (names: ReadonlyArray<string> | undefined, name: string) =>
  names === undefined ||
  ((names.some((pattern) => pattern === name) ||
    names.every((pattern) => pattern.startsWith("!"))) &&
    !names.includes(`!${name}`));

const settle = (manager: string) =>
  Schema.decodeSync(Renovate)(read("renovate.json"))
    .packageRules.filter(
      (rule) =>
        (rule.matchManagers === undefined || rule.matchManagers.includes(manager)) &&
        matches(rule.matchDepNames, "pnpm") &&
        matches(rule.matchPackageNames, "pnpm"),
    )
    .reduce<Record<string, Schema.Json>>((merged, rule) => {
      if (rule.minimumReleaseAge !== undefined) {
        merged.minimumReleaseAge = rule.minimumReleaseAge;
      }

      if (rule.schedule !== undefined) {
        merged.schedule = rule.schedule;
      }

      if (rule.groupName !== undefined) {
        merged.groupName = rule.groupName;
      }

      return merged;
    }, {});

test("both pnpm pins share one Renovate release gate and schedule", () => {
  assert.deepEqual(settle("mise"), settle("npm"));
  assert.equal(settle("mise").groupName, "pnpm");
});

test("Renovate extracts every annotated TypeScript pin", () => {
  const { customManagers } = Schema.decodeSync(Renovate)(read("renovate.json"));

  const files = spawnSync("git", ["grep", "-l", "^// renovate: ", "--", "*.ts"], {
    cwd: new URL("..", import.meta.url),
    encoding: "utf8",
  })
    .stdout.trim()
    .split("\n");

  assert.ok(files.includes("bootstrap/agent.ts"));

  for (const file of files) {
    const extracted = customManagers
      .filter((manager) =>
        manager.managerFilePatterns.some((pattern) => new RegExp(pattern.slice(1, -1)).test(file)),
      )
      .flatMap((manager) => manager.matchStrings)
      .some((pattern) => new RegExp(pattern).test(read(file)));

    assert.ok(extracted, `renovate.json must track ${file}`);
  }
});

const MiseTools = Schema.fromJsonString(
  Schema.Struct({
    tools: Schema.Record(
      Schema.String,
      Schema.Union([Schema.String, Schema.Struct({ version: Schema.String })]),
    ),
  }),
);

test("mise templates declare exact pins without floating or range versions", () => {
  const files = [
    "chezmoi/.chezmoitemplates/mise.toml",
    "chezmoi/.chezmoitemplates/darwin/mise.toml",
    "chezmoi/.chezmoitemplates/linux/mise.toml",
    "chezmoi/.chezmoitemplates/devbox/mise.toml",
  ];

  for (const file of files) {
    const parsed = spawnSync(
      "python3",
      ["-c", "import sys,tomllib,json; print(json.dumps(tomllib.loads(sys.stdin.read())))"],
      { input: read(file), encoding: "utf8" },
    );

    assert.equal(parsed.status, 0, `${file}: ${parsed.stderr}`);
    const { tools: entries } = Schema.decodeSync(MiseTools)(parsed.stdout);

    for (const [name, entry] of Object.entries(entries)) {
      const version = Predicate.isString(entry) ? entry : entry.version;
      assert.ok(version.length > 0, `${file}: ${name} has an empty version`);
      assert.notEqual(version, "latest", `${file}: ${name} must pin an exact version`);
      assert.doesNotMatch(
        version,
        /^[~^<>=*]|[*xX]$|\s/,
        `${file}: ${name} version ${version} must be an exact pin`,
      );
    }
  }
});

test("bootstrap guide mise_version matches verify workflow MISE_VERSION and Renovate tracking", () => {
  const bootstrap = read("docs/bootstrap.md");
  const workflowMatch = read(".github/workflows/verify.yml").match(/MISE_VERSION:\s*"(v[^"]+)"/);
  const workflowVersion = workflowMatch?.[1];

  assert.ok(workflowVersion, ".github/workflows/verify.yml must define MISE_VERSION");

  const bootstrapVersions = [...bootstrap.matchAll(/^\s*mise_version=(\S+)$/gm)].map(
    (match) => match[1],
  );

  assert.equal(bootstrapVersions.length, 2, "docs/bootstrap.md must pin amd64 and arm64 mise");

  for (const version of bootstrapVersions) {
    assert.equal(version, workflowVersion);
  }

  const renovate = Schema.decodeSync(Renovate)(read("renovate.json"));

  const bootstrapManager = renovate.customManagers.find(
    (manager) =>
      manager.customType === "regex" &&
      manager.depNameTemplate === "jdx/mise" &&
      manager.managerFilePatterns.includes(String.raw`/^docs/bootstrap\.md$/`),
  );

  assert.ok(bootstrapManager, "renovate.json must track docs/bootstrap.md mise pins");
  assert.equal(bootstrapManager.datasourceTemplate, "github-release-attachments");
  assert.equal(bootstrapManager.versioningTemplate, "semver");

  const matches = bootstrapManager.matchStrings.flatMap((pattern) => [
    ...bootstrap.matchAll(new RegExp(pattern, "g")),
  ]);

  assert.equal(matches.length, 2, "Renovate regex must match both amd64 and arm64 mise entries");

  const digests = new Set<string>();

  for (const match of matches) {
    assert.equal(match.groups?.currentValue, workflowVersion);
    assert.match(match.groups?.currentDigest ?? "", /^[0-9a-f]{64}$/);
    digests.add(match.groups?.currentDigest ?? "");
  }

  assert.equal(digests.size, 2, "amd64 and arm64 mise digests must be distinct");

  const miseGroup = renovate.packageRules.find(
    (rule) => rule.groupName === "mise" && rule.matchPackageNames?.includes("jdx/mise"),
  );

  assert.ok(miseGroup, "renovate.json must group jdx/mise across CI and bootstrap");
});
