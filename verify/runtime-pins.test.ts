import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { test } from "vite-plus/test";
import { Predicate, Schema } from "effect";

const read = (path: string) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");

test("both publishers use the same pinned Wax and isolate repository writes", () => {
  const pins = new Set<string>();

  for (const file of ["release", "native"]) {
    const workflow = read(`.github/workflows/${file}.yml`);

    const pin = workflow.match(
      /\/wax\/setup@[a-f0-9]{40}.*\n +with:\n +version: "[\d.]+"\n +sha256: [a-f0-9]{64}\n/,
    );

    assert.ok(pin, `${file} needs an action revision, version and archive digest`);
    pins.add(pin[0]);
    const writer = workflow.split("\n  publish:\n")[1]?.split("\n  inspect:\n")[0];
    assert.ok(writer);
    assert.match(writer, /environment: release/);
    assert.match(writer, /contents: write/);
    assert.match(writer, /run: wax publish\n +env:\n +GH_TOKEN: \$\{\{ github.token \}\}/);
    assert.doesNotMatch(writer, /checkout|secrets\.|create-github-app-token/);
    const inspector = workflow.split("\n  inspect:\n")[1];
    assert.ok(inspector);
    assert.match(inspector, /run: wax inspect/);
    assert.doesNotMatch(inspector, /: write|secrets\./);
  }

  assert.equal(pins.size, 1);
});

test("only the protected writer reads the retired draft and checks it before publishing", () => {
  const workflow = read(".github/workflows/release.yml");
  const [planner, jobs] = workflow.split("\n  publish:\n");
  const writer = jobs?.split("\n  inspect:\n")[0];
  assert.ok(planner && writer);
  assert.match(planner, /contents: read/);
  assert.doesNotMatch(planner, /: write|check-retired/);
  assert.ok(planner.includes('wax plan cli project --reserved "$RETIRED"'));
  assert.ok(planner.includes("RETIRED: &retired"));
  assert.match(
    writer,
    /wax check-retired "\$RETIRED"[\s\S]*RETIRED: \*retired[\s\S]*run: wax publish\n/,
  );
  assert.doesNotMatch(writer, /continue-on-error|always\(\)/);
});

test("main pushes queue before planning under the same lock as native publication", () => {
  const caller = read(".github/workflows/verify.yml").split("\n  publish:\n")[1];
  const native = read(".github/workflows/native.yml").split("\n  publish:\n")[1];

  assert.ok(caller && native);
  assert.ok(caller.includes("uses: $/.github/workflows/release.yml"));

  for (const job of [caller, native]) {
    assert.ok(job.includes("group: release-${{ github.repository }}-main"));
    assert.match(job, /cancel-in-progress: false\n +queue: max/);
  }
});

const MiseSettings = Schema.fromJsonString(
  Schema.Struct({
    settings: Schema.Struct({
      minimum_release_age: Schema.String,
      minimum_release_age_excludes: Schema.Array(Schema.String),
    }),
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

function parseToml(file: string, input = read(file)) {
  const parsed = spawnSync(
    "python3",
    ["-c", "import sys,tomllib,json; print(json.dumps(tomllib.loads(sys.stdin.read())))"],
    { input, encoding: "utf8" },
  );

  assert.equal(parsed.status, 0, `${file}: ${parsed.stderr}`);

  return parsed.stdout;
}

test("Xcode pin is a dotted release and its build", () => {
  const xcode = Schema.decodeSync(XcodePin)(read("chezmoi/.chezmoidata/xcode.json"));
  assert.equal(xcode.version, 1);
  assert.match(xcode.release, /^\d+\.\d+$/);
  assert.match(xcode.build, /^\d+[A-Z]\d+[a-z]?$/);
});

test("mise accepts immediate CLI, Blood and shared Node and Python updates", () => {
  const file = "chezmoi/private_dot_config/mise/config.toml.tmpl";
  const source = read(file);
  const settings = source.slice(source.indexOf("[settings]"), source.indexOf("[settings.github]"));
  const mise = Schema.decodeSync(MiseSettings)(parseToml(file, settings)).settings;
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

const tracked = (...args: ReadonlyArray<string>) =>
  spawnSync("git", args, { cwd: new URL("..", import.meta.url), encoding: "utf8" })
    .stdout.trim()
    .split("\n");

test("every custom Renovate pattern matches a file, and every annotated pin is extracted", () => {
  const { customManagers } = Schema.decodeSync(Renovate)(read("renovate.json"));
  const files = tracked("ls-files");
  const extracted = new Set<string>();

  for (const { managerFilePatterns, matchStrings } of customManagers) {
    const owned = files.filter((file) =>
      managerFilePatterns.some((pattern) => new RegExp(pattern.slice(1, -1)).test(file)),
    );

    for (const pattern of matchStrings) {
      const matched = owned.filter((file) => new RegExp(pattern).test(read(file)));
      assert.notEqual(matched.length, 0, `renovate.json matches nothing: ${pattern}`);
      matched.forEach((file) => extracted.add(file));
    }
  }

  for (const file of tracked("grep", "-lE", "^(//|#) renovate: ", "--", "*.ts", "*.toml")) {
    assert.ok(extracted.has(file), `renovate.json must track ${file}`);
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

test("mise templates are standalone TOML and declare exact pins", () => {
  parseToml("chezmoi/.chezmoitemplates/mise-tasks.toml");

  const files = [
    "chezmoi/.chezmoitemplates/mise.toml",
    "chezmoi/.chezmoitemplates/darwin/mise.toml",
    "chezmoi/.chezmoitemplates/linux/mise.toml",
    "chezmoi/.chezmoitemplates/devbox/mise.toml",
    "chezmoi/.chezmoitemplates/personal/mise.toml",
  ];

  for (const file of files) {
    const { tools: entries } = Schema.decodeSync(MiseTools)(parseToml(file));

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
