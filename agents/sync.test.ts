import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { afterEach, test } from "vite-plus/test";

import { readProfileModel } from "../profiles/model.ts";
import { writeLayer } from "./layer-fixture.ts";
import { DEFAULT_SKILLS_CLI_VERSION, main } from "./sync.ts";
import type { Runtime } from "./sync.ts";

const repoRoot = resolve(import.meta.dirname, "..");
const profileModel = readProfileModel(join(repoRoot, "profiles/profiles.json"));

type CommandCall = {
  command: string;
  args: ReadonlyArray<string>;
};

type FixtureOptions = {
  falseSuccesses?: ReadonlySet<string>;
  failures?: ReadonlyMap<string, FixtureFailure>;
  profile?: string;
  removalFailures?: ReadonlyMap<string, FixtureFailure>;
  updateFailure?: FixtureFailure;
};

type FixtureFailure = {
  stderr: string;
  stdout: string;
};

type FakeResult = { status: number; stdout: string; stderr: string };

class BufferWriter {
  value = "";

  write(message: string): void {
    this.value += message;
  }
}

class FixtureRuntime implements Runtime {
  readonly env: NodeJS.ProcessEnv;
  readonly stdout = new BufferWriter();
  readonly stderr = new BufferWriter();
  readonly calls: Array<CommandCall> = [];
  readonly installedCommands = new Set(["claude", "codex"]);
  recallStatus = 0;
  readonly falseSuccesses: ReadonlySet<string>;
  readonly failures: ReadonlyMap<string, FixtureFailure>;
  readonly home: string;
  readonly profile: string;
  readonly repoDir: string;
  readonly removalFailures: ReadonlyMap<string, FixtureFailure>;
  readonly updateFailure: FixtureFailure | undefined;

  constructor(repoDir: string, home: string, options: FixtureOptions = {}) {
    this.repoDir = repoDir;
    this.removalFailures = options.removalFailures ?? new Map();
    this.falseSuccesses = options.falseSuccesses ?? new Set();
    this.failures = options.failures ?? new Map();
    this.home = home;
    this.profile = options.profile ?? "workstation";
    this.updateFailure = options.updateFailure;
    this.env = { HOME: home, SKILLS_CLI_VERSION: "test-version" };
  }

  commandExists(command: string): boolean {
    return this.installedCommands.has(command);
  }

  run(command: string, args: ReadonlyArray<string>): FakeResult {
    this.calls.push({ command, args });

    if (command.endsWith("/resolve-profile.ts")) {
      const expectedFlag = args.indexOf("--expected");
      const expected = expectedFlag >= 0 ? args[expectedFlag + 1] : undefined;

      if (expected !== undefined && expected !== this.profile) {
        return { status: 3, stdout: "", stderr: "profile mismatch" };
      }

      if (!Object.hasOwn(profileModel.profiles, this.profile)) {
        return { status: 3, stdout: "", stderr: "unknown profile" };
      }

      return { status: 0, stdout: `${this.profile}\n`, stderr: "" };
    }

    if (command === "pnpm" && args[0] === "dlx" && args[2] === "add") {
      const skills = requestedSkills(args);

      for (const skill of skills) {
        const diagnostic = this.failures.get(skill);

        if (diagnostic !== undefined) {
          return { status: 1, stdout: diagnostic.stdout, stderr: diagnostic.stderr };
        }
      }

      for (const skill of skills) {
        if (this.falseSuccesses.has(skill)) {
          continue;
        }

        const skillDir = join(this.home, ".agents", "skills", skill);
        mkdirSync(skillDir, { recursive: true });
        writeFileSync(
          join(skillDir, "SKILL.md"),
          `---\nname: ${skill}\ndescription: Fixture\n---\n`,
        );
      }

      return { status: 0, stdout: "", stderr: "" };
    }

    if (command === "pnpm" && args[0] === "dlx" && args[2] === "remove") {
      const skill = args[3];

      if (skill === undefined) {
        throw new Error("skills remover call must include a skill name");
      }

      const diagnostic = this.removalFailures.get(skill);

      if (diagnostic !== undefined) {
        return { status: 1, stdout: diagnostic.stdout, stderr: diagnostic.stderr };
      }

      rmSync(join(this.home, ".agents", "skills", skill), { force: true, recursive: true });

      return { status: 0, stdout: "", stderr: "" };
    }

    if (command === "pnpm" && args[0] === "dlx" && args[2] === "update") {
      if (this.updateFailure !== undefined) {
        return {
          status: 1,
          stdout: this.updateFailure.stdout,
          stderr: this.updateFailure.stderr,
        };
      }

      return { status: 0, stdout: "", stderr: "" };
    }

    if (command === "recall") {
      return { status: this.recallStatus, stdout: "conflict", stderr: "" };
    }

    return { status: 99, stdout: "", stderr: `Unexpected command: ${command}` };
  }
}

const temporaryDirectories: Array<string> = [];

const fixtureSkills = [
  { name: "ok-before", source: "fixture/before" },
  { name: "fails-first", source: "fixture/failure-first" },
  { name: "ok-middle", source: "fixture/middle" },
  { name: "fails-second", source: "fixture/failure-second" },
  { name: "ok-after", source: "fixture/after" },
];

const fixturePersonalSkills = [{ name: "personal-only", source: "fixture/personal" }];

afterEach(() => {
  for (const path of temporaryDirectories.splice(0)) {
    rmSync(path, { force: true, recursive: true });
  }
});

type Fixture = { repoDir: string; home: string };

function createFixture(): Fixture {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-agents-sync-"));
  temporaryDirectories.push(root);
  const repoDir = join(root, "repo");
  const home = join(root, "home");

  mkdirSync(join(repoDir, "agents"), { recursive: true });
  mkdirSync(join(repoDir, "profiles"), { recursive: true });
  mkdirSync(home, { recursive: true });
  writeFileSync(
    join(repoDir, "profiles", "profiles.json"),
    readFileSync(join(repoRoot, "profiles", "profiles.json")),
  );
  writeLayer(repoDir, "base", { skills: fixtureSkills });
  writeLayer(repoDir, "personal", { skills: fixturePersonalSkills });

  mkdirSync(dirname(skillLockPath(home)), { recursive: true });
  writeFileSync(
    skillLockPath(home),
    JSON.stringify({ version: 1, skills: fixtureSkills }, null, 2),
  );

  return { repoDir, home };
}

function requestedSkills(args: ReadonlyArray<string>): Array<string> {
  const skillFlag = args.indexOf("-s");
  const skills = skillFlag >= 0 ? args.slice(skillFlag + 1) : [];

  if (skills.length === 0 || skills.some((skill) => skill.startsWith("-"))) {
    throw new Error("skills installer call must end with -s <name...>");
  }

  return skills;
}

function installCalls(runtime: FixtureRuntime): Array<CommandCall> {
  return runtime.calls.filter(
    (call) => call.command === "pnpm" && call.args[0] === "dlx" && call.args[2] === "add",
  );
}

function installedSkillNames(runtime: FixtureRuntime): Array<string> {
  return installCalls(runtime).flatMap((call) => requestedSkills(call.args));
}

function removedSkillNames(runtime: FixtureRuntime): Array<string> {
  return runtime.calls
    .filter(
      (call) => call.command === "pnpm" && call.args[0] === "dlx" && call.args[2] === "remove",
    )
    .map((call) => {
      const skill = call.args[3];

      if (skill === undefined) {
        throw new Error("recorded skills remover call must include a skill name");
      }

      return skill;
    });
}

function updateCalls(runtime: FixtureRuntime): Array<CommandCall> {
  return runtime.calls.filter(
    (call) => call.command === "pnpm" && call.args[0] === "dlx" && call.args[2] === "update",
  );
}

function skillLockPath(home: string): string {
  return join(home, ".local/state/dotfiles/agents", "skills.lock.json");
}

test("reports every installer failure after attempting the full manifest", () => {
  const { repoDir, home } = createFixture();

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([
      [
        "fails-first",
        {
          stdout: "installer token=stdout-secret",
          stderr: "npm error code E401\nnpm error token=stderr-secret",
        },
      ],
      ["fails-second", { stdout: "", stderr: "package source was not found" }],
    ]),
  });

  assert.equal(main([], runtime), 1);
  assert.deepEqual(installedSkillNames(runtime), [
    "ok-before",
    "fails-first",
    "ok-middle",
    "fails-second",
    "ok-after",
  ]);
  assert.match(runtime.stderr.value, /Skill installation failed for 2 skills:/);
  assert.match(runtime.stderr.value, /fails-first \(fixture\/failure-first, exit 1\)/);
  assert.match(runtime.stderr.value, /fails-second \(fixture\/failure-second, exit 1\)/);
  assert.match(runtime.stderr.value, /installer token=\[REDACTED\]/);
  assert.match(runtime.stderr.value, /npm error token=\[REDACTED\]/);
  assert.match(runtime.stderr.value, /package source was not found/);
  assert.doesNotMatch(runtime.stderr.value, /stdout-secret|stderr-secret/);
  assert.doesNotMatch(runtime.stdout.value, /Done\./);
});

test("clones each source once for all of its skills", () => {
  const { repoDir, home } = createFixture();
  writeLayer(repoDir, "base", {
    skills: [
      { name: "shared-a", source: "fixture/shared" },
      { name: "solo", source: "fixture/solo" },
      { name: "shared-b", source: "fixture/shared" },
    ],
  });

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([["shared-b", { stdout: "", stderr: "HTTP 429" }]]),
  });

  assert.equal(main([], runtime), 1);
  assert.deepEqual(
    installCalls(runtime).map((call) => [call.args[3], requestedSkills(call.args)]),
    [
      ["fixture/shared", ["shared-a", "shared-b"]],
      ["fixture/solo", ["solo"]],
    ],
  );
  assert.match(runtime.stderr.value, /Skill installation failed for 2 skills:/);
  assert.match(runtime.stderr.value, /shared-a \(fixture\/shared, exit 1\)/);
  assert.match(runtime.stderr.value, /shared-b \(fixture\/shared, exit 1\)/);
});

test("rejects a false-success installer result when the installed artifact is missing", () => {
  const { repoDir, home } = createFixture();

  const runtime = new FixtureRuntime(repoDir, home, {
    falseSuccesses: new Set(["ok-middle"]),
  });

  assert.equal(main([], runtime), 1);
  assert.deepEqual(installedSkillNames(runtime), [
    "ok-before",
    "fails-first",
    "ok-middle",
    "fails-second",
    "ok-after",
  ]);
  assert.match(runtime.stderr.value, /ok-middle \(fixture\/middle, invalid installed artifact\)/);
  assert.match(runtime.stderr.value, /installer reported success but .*SKILL\.md is missing/);
  assert.doesNotMatch(runtime.stdout.value, /Done\./);
});

test("completes a successful skill sync without Git or rule changes", () => {
  const { repoDir, home } = createFixture();
  mkdirSync(join(home, ".claude"), { recursive: true });
  mkdirSync(join(home, ".codex"), { recursive: true });
  writeFileSync(join(home, ".claude", "CLAUDE.md"), "existing Claude rules\n");
  writeFileSync(join(home, ".codex", "AGENTS.md"), "existing Codex rules\n");
  const runtime = new FixtureRuntime(repoDir, home);
  runtime.env.SKILLS_CLI_VERSION = "";

  assert.equal(main([], runtime), 0);
  assert.match(runtime.stdout.value, /Done\./);
  assert.equal(updateCalls(runtime).length, 0);
  assert.equal(
    runtime.calls.find((call) => call.command === "pnpm" && call.args[0] === "dlx")?.args[1],
    `skills@${DEFAULT_SKILLS_CLI_VERSION}`,
  );
  assert.equal(
    runtime.calls.some((call) => call.command === "git"),
    false,
  );
  assert.equal(readFileSync(join(home, ".claude", "CLAUDE.md"), "utf8"), "existing Claude rules\n");
  assert.equal(readFileSync(join(home, ".codex", "AGENTS.md"), "utf8"), "existing Codex rules\n");
});

test("a switch cannot publish while a standalone personal skill install is writing", () => {
  const { repoDir, home } = createFixture();
  const runtime = new FixtureRuntime(repoDir, home, { profile: "devbox personal" });
  const marker = join(home, ".config/dotfiles/profile");
  mkdirSync(dirname(marker), { recursive: true });
  writeFileSync(marker, "devbox personal\n", { mode: 0o600 });
  const run = runtime.run.bind(runtime);
  let attempted = false;
  runtime.run = (command, args) => {
    if (command === "pnpm" && !attempted) {
      attempted = true;

      const result = spawnSync(
        process.execPath,
        [join(repoRoot, "bootstrap/install.ts"), "--profile", "base", "--switch-profile"],
        {
          env: { HOME: home, PATH: "/usr/bin:/bin", DOTFILES_INSTALL_REPO_ROOT: repoDir },
          encoding: "utf8",
        },
      );

      assert.equal(result.status, 3, result.stderr);
      assert.match(result.stderr, /profile lock/);
    }

    return run(command, args);
  };

  assert.equal(main([], runtime), 0, runtime.stderr.value);
  assert.ok(attempted);
  assert.equal(existsSync(`${marker}.pending`), false);
  assert.equal(existsSync(join(home, ".dotfiles-profile.lock")), false);
});

test("installs the personal layer only for personal profiles", () => {
  const { repoDir, home } = createFixture();
  const runtime = new FixtureRuntime(repoDir, home, { profile: "devbox personal" });

  assert.equal(main(["--profile", "devbox personal"], runtime), 0);
  assert.deepEqual(
    installedSkillNames(runtime),
    [...fixtureSkills, ...fixturePersonalSkills].map((skill) => skill.name),
  );
  assert.match(runtime.stdout.value, /Profile: devbox personal/);
  assert.match(runtime.stdout.value, /Skill layers: base, devbox, personal/);
});

test("rejects duplicate names across selected layers before installing skills", () => {
  const { repoDir, home } = createFixture();
  writeLayer(repoDir, "personal", {
    skills: [{ name: fixtureSkills[0]?.name, source: "fixture/conflict" }],
  });
  const runtime = new FixtureRuntime(repoDir, home, { profile: "workstation personal" });

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, /Invalid layered skills/);
  assert.equal(installedSkillNames(runtime).length, 0);
});

test("refuses an unknown profile before managing skills", () => {
  const { repoDir, home } = createFixture();
  const runtime = new FixtureRuntime(repoDir, home, { profile: "unsupported" });

  assert.equal(main([], runtime), 3);
  assert.match(runtime.stderr.value, /Profile resolution failed/);
  assert.equal(runtime.calls.length, 1);
  assert.ok(runtime.calls[0]?.command.endsWith("/resolve-profile.ts"));
});

test("initializes a missing ownership lock without removing unowned skills", () => {
  const { repoDir, home } = createFixture();
  rmSync(skillLockPath(home));
  const unownedSkill = join(home, ".agents", "skills", "manual-skill");
  mkdirSync(unownedSkill, { recursive: true });
  writeFileSync(join(unownedSkill, "SKILL.md"), "manual skill\n");
  const runtime = new FixtureRuntime(repoDir, home);

  assert.equal(main([], runtime), 0);
  assert.deepEqual(removedSkillNames(runtime), []);
  assert.equal(existsSync(unownedSkill), true);
  assert.deepEqual(JSON.parse(readFileSync(skillLockPath(home), "utf8")), {
    version: 1,
    skills: fixtureSkills,
  });
  assert.match(
    runtime.stdout.value,
    /Initializing managed skills lock without removing existing skills/,
  );
});

test("removes only skills dropped from the previous managed lock", () => {
  const { repoDir, home } = createFixture();
  const retiredSkill = { name: "retired-managed", source: "fixture/retired" };
  writeFileSync(
    skillLockPath(home),
    JSON.stringify({ version: 1, skills: [...fixtureSkills, retiredSkill] }, null, 2),
  );
  const retiredDirectory = join(home, ".agents", "skills", retiredSkill.name);
  const unownedDirectory = join(home, ".agents", "skills", "manual-skill");
  mkdirSync(retiredDirectory, { recursive: true });
  mkdirSync(unownedDirectory, { recursive: true });
  const runtime = new FixtureRuntime(repoDir, home);

  assert.equal(main([], runtime), 0);
  assert.deepEqual(removedSkillNames(runtime), [retiredSkill.name]);

  const removalCall = runtime.calls.find(
    (call) => call.command === "pnpm" && call.args[2] === "remove",
  );

  assert.deepEqual(removalCall?.args, [
    "dlx",
    "skills@test-version",
    "remove",
    retiredSkill.name,
    "-g",
    "-y",
  ]);
  assert.equal(existsSync(retiredDirectory), false);
  assert.equal(existsSync(unownedDirectory), true);
  assert.deepEqual(JSON.parse(readFileSync(skillLockPath(home), "utf8")), {
    version: 1,
    skills: fixtureSkills,
  });
});

test("removes stale managed skills when no supported agent is installed", () => {
  const { repoDir, home } = createFixture();
  const retiredSkill = { name: "retired-managed", source: "fixture/retired" };
  writeFileSync(
    skillLockPath(home),
    JSON.stringify({ version: 1, skills: [...fixtureSkills, retiredSkill] }, null, 2),
  );
  const retiredDirectory = join(home, ".agents", "skills", retiredSkill.name);
  const unownedDirectory = join(home, ".agents", "skills", "manual-skill");
  mkdirSync(retiredDirectory, { recursive: true });
  mkdirSync(unownedDirectory, { recursive: true });
  const runtime = new FixtureRuntime(repoDir, home);
  runtime.installedCommands.clear();

  assert.equal(main([], runtime), 0);
  assert.deepEqual(installedSkillNames(runtime), []);
  assert.deepEqual(removedSkillNames(runtime), [retiredSkill.name]);
  assert.equal(existsSync(retiredDirectory), false);
  assert.equal(existsSync(unownedDirectory), true);
  assert.deepEqual(JSON.parse(readFileSync(skillLockPath(home), "utf8")), {
    version: 1,
    skills: fixtureSkills,
  });
  assert.match(runtime.stdout.value, /skipping skill installation/);
});

test("after a failed batch recover new skills and preserve pre-existing ones", () => {
  const { repoDir, home } = createFixture();
  writeFileSync(skillLockPath(home), JSON.stringify({ version: 1, skills: [] }));
  mkdirSync(join(home, ".agents/skills/ok-middle"), { recursive: true });

  const first = new FixtureRuntime(repoDir, home, {
    failures: new Map([["fails-first", { stdout: "", stderr: "failed" }]]),
  });

  assert.equal(main([], first), 1);
  writeLayer(repoDir, "base", { skills: [] });
  const retry = new FixtureRuntime(repoDir, home);
  assert.equal(main([], retry), 0, retry.stderr.value);
  assert.deepEqual(removedSkillNames(retry).sort(), ["fails-second", "ok-after", "ok-before"]);
  assert.ok(existsSync(join(home, ".agents/skills/ok-middle/SKILL.md")));
});

test("retry only outstanding removals after interrupted recovery", () => {
  const { repoDir, home } = createFixture();
  writeFileSync(skillLockPath(home), JSON.stringify({ version: 1, skills: [] }));
  const failure = new Map([["fails-first", { stdout: "", stderr: "failed" }]]);
  assert.equal(main([], new FixtureRuntime(repoDir, home, { failures: failure })), 1);
  writeLayer(repoDir, "base", { skills: [] });

  const partial = new FixtureRuntime(repoDir, home, {
    removalFailures: new Map([["ok-middle", { stdout: "", stderr: "busy" }]]),
  });

  assert.equal(main([], partial), 1);
  const retry = new FixtureRuntime(repoDir, home);
  assert.equal(main([], retry), 0);
  assert.deepEqual(removedSkillNames(retry), ["ok-middle"]);
});

test("does not prune or advance ownership when installation fails", () => {
  const { repoDir, home } = createFixture();
  const retiredSkill = { name: "retired-managed", source: "fixture/retired" };
  const previousLock = { version: 1, skills: [...fixtureSkills, retiredSkill] };
  writeFileSync(skillLockPath(home), JSON.stringify(previousLock, null, 2));
  const retiredDirectory = join(home, ".agents", "skills", retiredSkill.name);
  mkdirSync(retiredDirectory, { recursive: true });

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([["fails-first", { stdout: "", stderr: "install failed" }]]),
  });

  assert.equal(main([], runtime), 1);
  assert.deepEqual(removedSkillNames(runtime), []);
  assert.equal(existsSync(retiredDirectory), true);
  assert.deepEqual(JSON.parse(readFileSync(skillLockPath(home), "utf8")), previousLock);
});

test("does not advance ownership when a managed removal fails", () => {
  const { repoDir, home } = createFixture();
  const retiredSkill = { name: "retired-managed", source: "fixture/retired" };
  const previousLock = { version: 1, skills: [...fixtureSkills, retiredSkill] };
  writeFileSync(skillLockPath(home), JSON.stringify(previousLock, null, 2));
  const retiredDirectory = join(home, ".agents", "skills", retiredSkill.name);
  mkdirSync(retiredDirectory, { recursive: true });

  const runtime = new FixtureRuntime(repoDir, home, {
    removalFailures: new Map([[retiredSkill.name, { stdout: "", stderr: "remove failed" }]]),
  });

  assert.equal(main([], runtime), 1);
  assert.deepEqual(removedSkillNames(runtime), [retiredSkill.name]);
  assert.equal(existsSync(retiredDirectory), true);
  assert.deepEqual(JSON.parse(readFileSync(skillLockPath(home), "utf8")), previousLock);
  assert.match(runtime.stderr.value, /Managed skill removal failed for 1 skill/);
});

test.each([
  [
    "an unsafe ownership lock name",
    (repoDir: string, home: string) =>
      writeFileSync(
        skillLockPath(home),
        JSON.stringify({ version: 1, skills: [{ name: "../manual", source: "fixture/unsafe" }] }),
      ),
    /Invalid managed skills lock/,
  ],
  [
    "an invalid manifest",
    (repoDir: string) => writeLayer(repoDir, "base", { skills: [{ name: "missing-source" }] }),
    /Invalid skills manifest.*expected non-empty name\/source strings/,
  ],
])("rejects %s before changing skills", (_case, corrupt, message) => {
  const { repoDir, home } = createFixture();
  corrupt(repoDir, home);
  const runtime = new FixtureRuntime(repoDir, home);

  assert.equal(main([], runtime), 1);
  assert.match(runtime.stderr.value, message);
  assert.equal(installedSkillNames(runtime).length, 0);
  assert.equal(removedSkillNames(runtime).length, 0);
});

test("prints help without syncing", () => {
  const { repoDir, home } = createFixture();
  const runtime = new FixtureRuntime(repoDir, home);

  assert.equal(main(["--help"], runtime), 0);
  assert.match(
    runtime.stdout.value,
    /Usage: \.\/agents\/sync\.ts \[--profile PROFILE\] \[--update\]/,
  );
  assert.equal(runtime.calls.length, 0);
});

test("runs skills update -g after a successful sync when --update is passed", () => {
  const { repoDir, home } = createFixture();
  const runtime = new FixtureRuntime(repoDir, home);

  assert.equal(main(["--update"], runtime), 0);
  assert.deepEqual(
    updateCalls(runtime).map((call) => call.args),
    [["dlx", "skills@test-version", "update", "-g", "-y"]],
  );
  assert.match(runtime.stdout.value, /Updating globally installed skills\.\.\./);
  assert.match(runtime.stdout.value, /Done\./);
  assert.equal(installedSkillNames(runtime).length, fixtureSkills.length);
});

function recallCalls(commands: ReadonlyArray<string>, status = 0) {
  const { repoDir, home } = createFixture();
  const runtime = new FixtureRuntime(repoDir, home);
  runtime.installedCommands.clear();

  for (const command of commands) {
    runtime.installedCommands.add(command);
  }

  runtime.recallStatus = status;
  assert.equal(main([], runtime), status === 0 ? 0 : 1);

  return runtime.calls.filter((call) => call.command === "recall").map((call) => call.args[1]);
}

test("installs the skill that recall ships once per shared skills folder", () => {
  assert.deepEqual(recallCalls(["claude", "codex", "opencode"]), []);
  assert.deepEqual(recallCalls(["claude", "codex", "opencode", "recall"]), ["claude", "codex"]);
  assert.deepEqual(recallCalls(["opencode", "recall"]), ["codex"]);
  assert.deepEqual(recallCalls(["claude", "codex", "recall"], 6), ["claude"]);
});

test("reports updater failure after the managed sync already completed", () => {
  const { repoDir, home } = createFixture();

  const runtime = new FixtureRuntime(repoDir, home, {
    updateFailure: { stdout: "", stderr: "rate limited" },
  });

  assert.equal(main(["--update"], runtime), 1);
  assert.equal(updateCalls(runtime).length, 1);
  assert.deepEqual(JSON.parse(readFileSync(skillLockPath(home), "utf8")), {
    version: 1,
    skills: fixtureSkills,
  });
  assert.match(runtime.stderr.value, /Global skill update failed \(exit 1\)/);
  assert.match(runtime.stderr.value, /Manifest sync already completed/);
  assert.doesNotMatch(runtime.stdout.value, /Done\./);
});

test("skips the updater when managed skill installation fails", () => {
  const { repoDir, home } = createFixture();

  const runtime = new FixtureRuntime(repoDir, home, {
    failures: new Map([["fails-first", { stdout: "", stderr: "boom" }]]),
  });

  assert.equal(main(["--update"], runtime), 1);
  assert.equal(updateCalls(runtime).length, 0);
  assert.match(runtime.stderr.value, /Skill installation failed for 1 skill/);
});

test("the executable TypeScript entrypoint runs the CLI", () => {
  const scriptPath = join(import.meta.dirname, "sync.ts");
  const result = spawnSync(scriptPath, ["unexpected"], { encoding: "utf8" });

  assert.equal(result.status, 2);
  assert.match(result.stderr, /Usage: \.\/agents\/sync\.ts \[--profile PROFILE\] \[--update\]/);
  assert.match(result.stderr, /Unknown argument: unexpected/);
});

test("ownership survives the deletion of the checkout that provisioned it", () => {
  const { repoDir, home } = createFixture();
  rmSync(skillLockPath(home));
  const manualSkill = join(home, ".agents", "skills", "manual-skill");
  mkdirSync(manualSkill, { recursive: true });
  assert.equal(main([], new FixtureRuntime(repoDir, home)), 0);
  rmSync(repoDir, { recursive: true });

  const fresh = createFixture().repoDir;
  writeLayer(fresh, "base", {
    skills: fixtureSkills.filter((skill) => skill.name !== "ok-after"),
  });
  const runtime = new FixtureRuntime(fresh, home);

  assert.equal(main([], runtime), 0);
  assert.deepEqual(removedSkillNames(runtime), ["ok-after"]);
  assert.ok(existsSync(manualSkill));
});

test("another checkout without the overlay keeps overlay-owned skills", () => {
  const { repoDir, home } = createFixture();
  writeFileSync(
    join(repoDir, "agents", "local.json"),
    JSON.stringify({ skills: [{ name: "machine-only", source: "fixture/machine" }] }),
    { mode: 0o600 },
  );
  assert.equal(main([], new FixtureRuntime(repoDir, home)), 0);

  const other = new FixtureRuntime(createFixture().repoDir, home);
  assert.equal(main([], other), 0);
  assert.deepEqual(removedSkillNames(other), []);

  writeFileSync(join(repoDir, "agents/local.json"), '{"plugins":[]}');
  const omitted = new FixtureRuntime(repoDir, home);
  assert.equal(main([], omitted), 0);
  assert.deepEqual(removedSkillNames(omitted), []);

  rmSync(join(repoDir, "agents", "local.json"));
  const owner = new FixtureRuntime(repoDir, home);
  assert.equal(main([], owner), 0);
  assert.deepEqual(removedSkillNames(owner), ["machine-only"]);
});

const overlay = (repoDir: string, name: string) =>
  writeFileSync(
    join(repoDir, "agents", "local.json"),
    JSON.stringify({ skills: [{ name, source: `fixture/${name}` }] }),
    { mode: 0o600 },
  );

test("checkouts with their own overlays keep each other's skills", () => {
  const first = createFixture();
  const second = createFixture().repoDir;
  overlay(first.repoDir, "first-only");
  overlay(second, "second-only");
  assert.equal(main([], new FixtureRuntime(first.repoDir, first.home)), 0);

  const runtime = new FixtureRuntime(second, first.home);
  assert.equal(main([], runtime), 0);
  assert.deepEqual(removedSkillNames(runtime), []);
});
