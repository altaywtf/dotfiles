import { templateData } from "../../profiles/selection.ts";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmod, mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test, vi } from "vite-plus/test";
import type { TestContext } from "vite-plus/test";
import { Effect, FileSystem, Result, Schema } from "effect";
import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { CommandRunner } from "../../lib/command.ts";
import { isCliFailure } from "../../lib/program.ts";
import {
  comparePlist,
  manageSchedule,
  parseLaunchdPrint,
  receiptWarning,
  updateLabel,
} from "./schedule.ts";

const repoRoot = resolve(import.meta.dirname, "../..");

const RenderedJob = Schema.fromJsonString(
  Schema.Struct({
    Label: Schema.String,
    Disabled: Schema.Boolean,
    ProcessType: Schema.String,
    RunAtLoad: Schema.Boolean,
    KeepAlive: Schema.optionalKey(Schema.Json),
    StartCalendarInterval: Schema.Json,
    ProgramArguments: Schema.Json,
    EnvironmentVariables: Schema.Record(Schema.String, Schema.String),
  }),
);

const systemService = `system/${updateLabel}.fixture`;
const systemPlist = `/Library/LaunchDaemons/${updateLabel}.fixture.plist`;
const sudoConfig = "SUDO_AGE_CIPHERTEXT_FILE=/fixture/sudo.age\n";

async function scheduler(
  t: TestContext,
  options: {
    loaded?: "gui" | "system";
    systemPlist?: boolean;
    kickstartStatus?: number;
    devbox?: string;
  } = {},
) {
  const uid = process.getuid?.();
  assert.ok(uid, "enrollment requires an unprivileged Unix user");
  const home = await mkdtemp(join(tmpdir(), "dotfiles-schedule-"));
  t.onTestFinished(() => rm(home, { recursive: true, force: true }));
  const gui = `gui/${uid}/${updateLabel}`;
  const plist = join(home, `Library/LaunchAgents/${updateLabel}.plist`);
  const config = join(home, ".config/dotfiles");
  await mkdir(config, { recursive: true });

  if (options.devbox !== undefined) {
    await writeFile(join(config, "devbox.env"), options.devbox, { mode: 0o600 });
  }

  const installPlist = async () => {
    await mkdir(dirname(plist), { recursive: true });
    await writeFile(plist, "fixture: plutil is stubbed at the process boundary", { mode: 0o600 });
  };

  const services = { gui, system: systemService };
  let loaded = options.loaded && services[options.loaded];
  const calls: Array<Array<string>> = [];

  const runner = CommandRunner.of({
    run: (command, args = []) => {
      calls.push([command, ...args]);

      if (command === "id") {
        return Effect.succeed({ status: 0, stdout: "fixture\n", stderr: "" });
      }

      if (command === "plutil") {
        return Effect.succeed({ status: 0, stdout: JSON.stringify(fixturePlist), stderr: "" });
      }

      if (args[0] === "print") {
        const status = args[1] === loaded ? 0 : 113;

        return Effect.succeed({
          status,
          stdout: status === 0 ? launchdPrintFixture : "",
          stderr: "",
        });
      }

      if (args[0] === "bootstrap") {
        loaded = gui;
      }

      const status = args.includes("kickstart") ? (options.kickstartStatus ?? 0) : 0;

      return Effect.succeed({ status, stdout: "", stderr: status ? "launch failed" : "" });
    },
  });

  const manage = (action: string, interactive = false) =>
    Effect.runPromise(
      manageSchedule(action, home, uid, interactive).pipe(
        Effect.updateService(FileSystem.FileSystem, (fs) => ({
          ...fs,
          exists: (path) =>
            path === systemPlist ? Effect.succeed(options.systemPlist ?? false) : fs.exists(path),
        })),
        Effect.provideService(CommandRunner, runner),
        Effect.provide(nodeServices),
        Effect.result,
      ),
    );

  const systemProbes = [
    ["launchctl", "print", gui],
    ["id", "-un", String(uid)],
    ["launchctl", "print", systemService],
  ];

  return { uid, home, config, gui, plist, installPlist, calls, manage, systemProbes };
}

test("on-demand updates reuse the loaded service without killing its current work", async (t) => {
  const { manage, gui, calls } = await scheduler(t, { loaded: "gui" });
  assert.ok(Result.isSuccess(await manage("run")));
  assert.deepEqual(
    calls.filter(([, action]) => action !== "print"),
    [["launchctl", "kickstart", gui]],
  );
});

test("a missing job cannot silently run an uncoordinated updater", async (t) => {
  const { manage, systemProbes, calls } = await scheduler(t, { devbox: sudoConfig });
  const result = await manage("run");

  assert.ok(Result.isFailure(result));
  assert.match(String(result.failure), /enable the scheduler first/);
  assert.deepEqual(calls, systemProbes);
});

const kickstart = ["/bin/launchctl", "kickstart", systemService];

test.for([
  {
    caller: "enrolled devboxes use the sudo helper",
    options: { devbox: sudoConfig, interactive: false },
    argv: [process.execPath, join(repoRoot, "identity/devbox-sudo.ts"), "--", ...kickstart],
  },
  {
    caller: "unattended callers without the helper never wait on a sudo prompt",
    options: { devbox: "DEVBOX_USER=fixture\n", interactive: false },
    argv: ["/usr/bin/sudo", "-n", "--", ...kickstart],
    status: 1,
  },
  {
    caller: "terminal callers without the helper get the sudo prompt",
    options: { interactive: true },
    argv: ["/usr/bin/sudo", "--", ...kickstart],
  },
])("system updater kickstart: $caller", async ({ options, argv, status = 0 }, t) => {
  const { manage, calls, systemProbes } = await scheduler(t, {
    loaded: "system",
    kickstartStatus: status,
    ...options,
  });

  const result = await manage("run", options.interactive);
  assert.deepEqual(calls, [...systemProbes, argv]);

  if (status === 0) {
    assert.ok(Result.isSuccess(result));
  } else {
    assert.ok(Result.isFailure(result));
    assert.ok(String(result.failure).includes(`run: sudo ${kickstart.join(" ")}`));
  }
});

test("on-demand launch failures reach the caller", async (t) => {
  const { manage } = await scheduler(t, { loaded: "gui", kickstartStatus: 5 });
  const result = await manage("run");
  assert.ok(Result.isFailure(result) && isCliFailure(result.failure));
  assert.equal(result.failure.exitCode, 5);
});

for (const loaded of [false, true]) {
  test(`disabling a ${loaded ? "loaded" : "missing"} job persists its disabled state`, async (t) => {
    const { manage, calls, gui, uid } = await scheduler(t, { loaded: loaded ? "gui" : undefined });
    assert.ok(Result.isSuccess(await manage("disable")));
    assert.deepEqual(calls, [
      ["launchctl", "print", gui],
      ["launchctl", "disable", gui],
      ...(loaded ? [["launchctl", "bootout", gui]] : []),
      ["id", "-un", String(uid)],
      ["launchctl", "print", systemService],
    ]);
  });
}

test("disabling fails while the system updater stays enrolled", async (t) => {
  const { manage } = await scheduler(t, { loaded: "system" });
  const result = await manage("disable");
  assert.ok(Result.isFailure(result) && isCliFailure(result.failure));
  assert.match(result.failure.message, /system updater still enrolled/);
});

for (const kind of ["regular", "writable", "symlink", "system"] as const) {
  test(`enrollment checks the ${kind} plist before enabling a job`, async (t) => {
    const { manage, calls, uid, gui, config, plist, installPlist } = await scheduler(t, {
      systemPlist: kind === "system",
    });

    await writeFile(join(config, "profile"), "workstation\n", { mode: 0o600 });
    await installPlist();

    if (kind === "writable") {
      await chmod(plist, 0o622);
    }

    if (kind === "symlink") {
      await rm(plist);
      await symlink(join(config, "profile"), plist);
    }

    const result = await manage("enable");

    const probes = [
      ["launchctl", "print", gui],
      ["id", "-un", String(uid)],
    ];

    if (kind === "regular") {
      assert.ok(Result.isSuccess(result));
      assert.deepEqual(calls, [
        ...probes,
        ["plutil", "-lint", plist],
        ["launchctl", "enable", gui],
        ["launchctl", "bootstrap", `gui/${uid}`, plist],
        ["launchctl", "print", gui],
      ]);
    } else {
      const reason = {
        system: /system updater already enrolled/,
        symlink: /must not be a symlink/,
        writable: /owning user/,
      };

      assert.ok(Result.isFailure(result));
      assert.match(String(result.failure), reason[kind]);
      assert.deepEqual(calls, probes);
    }
  });
}

const launchdPrintFixture = `gui/501/local.dotfiles.software-update = {
\tactive count = 0
\tpath = /Users/fixture/Library/LaunchAgents/local.dotfiles.software-update.plist
\ttype = LaunchAgent
\tstate = not running

\tprogram = /Users/fixture/.local/share/mise/shims/node
\targuments = {
\t\t/Users/fixture/.local/share/mise/shims/node
\t\t/Users/fixture/projects/dotfiles/maintenance/run.ts
\t\tsoftware-update
\t\t--
\t\t/opt/homebrew/bin/topgrade
\t\t--yes
\t}

\tinherited environment = {
\t\tSSH_AUTH_SOCK => /var/run/com.apple.launchd.fixture/Listeners
\t}

\tdefault environment = {
\t\tPATH => /usr/bin:/bin:/usr/sbin:/sbin
\t}

\tenvironment = {
\t\tOSLogRateLimit => 64
\t\tGIT_TERMINAL_PROMPT => 0
\t\tPATH => /Users/fixture/.local/bin:/usr/bin:/bin
\t\tNO_COLOR => 1
\t\tXPC_SERVICE_NAME => local.dotfiles.software-update
\t}

\tevent triggers = {
\t\tlocal.dotfiles.software-update.268435486 => {
\t\t\tdescriptor = {
\t\t\t\t"Minute" => 23
\t\t\t\t"Hour" => 18
\t\t\t}
\t\t}
\t}
}
`;

const fixtureArguments = [
  "/Users/fixture/.local/share/mise/shims/node",
  "/Users/fixture/projects/dotfiles/maintenance/run.ts",
  "software-update",
  "--",
  "/opt/homebrew/bin/topgrade",
  "--yes",
];

const fixturePlist = {
  ProgramArguments: fixtureArguments,
  EnvironmentVariables: {
    GIT_TERMINAL_PROMPT: "0",
    PATH: "/Users/fixture/.local/bin:/usr/bin:/bin",
    NO_COLOR: "1",
  },
};

test("launchctl print parsing extracts only the job's own arguments and environment", () => {
  const loaded = parseLaunchdPrint(launchdPrintFixture);
  assert.deepEqual(loaded.arguments, fixtureArguments);
  assert.equal(loaded.environment?.GIT_TERMINAL_PROMPT, "0");
  assert.equal(loaded.environment?.XPC_SERVICE_NAME, "local.dotfiles.software-update");
  assert.equal(
    loaded.environment?.SSH_AUTH_SOCK,
    undefined,
    "inherited environment must not leak in",
  );
  assert.equal(
    loaded.environment?.PATH,
    "/Users/fixture/.local/bin:/usr/bin:/bin",
    "default environment must not win",
  );
  assert.deepEqual(parseLaunchdPrint("garbage without blocks"), {});
  assert.deepEqual(
    parseLaunchdPrint("\targuments = {\n\t\tunclosed"),
    {},
    "unterminated blocks parse to nothing",
  );
});

test("drift detection compares the loaded job against the rendered plist defensively", () => {
  const loaded = parseLaunchdPrint(launchdPrintFixture);
  assert.deepEqual(comparePlist(loaded, fixturePlist), { comparable: true, drift: [] });

  const rescheduled = {
    ...fixturePlist,
    StartCalendarInterval: [{ Hour: 3, Minute: 0 }],
    WorkingDirectory: "/elsewhere",
  };

  assert.deepEqual(
    comparePlist(loaded, rescheduled),
    { comparable: true, drift: [] },
    "schedule and working directory are outside the comparison",
  );

  const changedArguments = {
    ...fixturePlist,
    ProgramArguments: [...fixtureArguments.slice(0, -1), "--dry-run"],
  };

  assert.match(comparePlist(loaded, changedArguments).drift.join("\n"), /ProgramArguments differ/);

  const changedEnvironment = {
    ...fixturePlist,
    EnvironmentVariables: { ...fixturePlist.EnvironmentVariables, NO_COLOR: "0" },
  };

  assert.match(
    comparePlist(loaded, changedEnvironment).drift.join("\n"),
    /EnvironmentVariables\.NO_COLOR differs/,
  );
  assert.equal(comparePlist(loaded, { ProgramArguments: "not-a-list" }).comparable, false);
  assert.equal(comparePlist({}, fixturePlist).comparable, false);
  assert.equal(comparePlist(loaded, null).comparable, false);
});

const receipt = (finishedAt: string) =>
  JSON.stringify({
    version: 1,
    job: "software-update",
    startedAt: finishedAt,
    finishedAt,
    exitCode: 0,
  });

test("stale, missing, and unreadable receipts are flagged while fresh ones pass", () => {
  const now = Date.parse("2026-09-07T12:00:00Z");
  assert.equal(receiptWarning(receipt("2026-09-07T06:30:00Z"), now), undefined);
  assert.match(receiptWarning(receipt("2026-09-06T22:00:00Z"), now) ?? "", /older than 13 hours/);
  assert.equal(
    receiptWarning(receipt("2026-09-06T23:30:00Z"), now),
    undefined,
    "12.5h stays inside the 13h budget",
  );
  assert.match(receiptWarning("not json", now) ?? "", /unreadable/);
  assert.match(receiptWarning(JSON.stringify({ startedAt: 42 }), now) ?? "", /unreadable/);
  assert.match(receiptWarning(undefined, now) ?? "", /no update receipt exists/);
  assert.equal(
    receiptWarning(JSON.stringify({ state: "running", startedAt: "2026-09-07T11:00:00Z" }), now),
    undefined,
  );
});

test("status compares the loaded job with the rendered on-disk plist", async (t) => {
  const { manage, home, gui, calls, plist, installPlist } = await scheduler(t, { loaded: "gui" });
  await installPlist();
  await mkdir(join(home, ".local/state/dotfiles/updates"), { recursive: true });
  await writeFile(
    join(home, ".local/state/dotfiles/updates/software-update.json"),
    receipt(new Date().toISOString()),
  );
  const log = vi.spyOn(console, "log");
  assert.ok(Result.isSuccess(await manage("status")));
  assert.match(log.mock.calls.flat().join("\n"), /match the on-disk plist/);
  assert.doesNotMatch(log.mock.calls.flat().join("\n"), /WARNING/);
  assert.deepEqual(calls, [
    ["launchctl", "print", gui],
    ["plutil", "-convert", "json", "-o", "-", plist],
  ]);
});

test("rendered profiles keep updater scope, scheduling, and paths valid", async () => {
  const root = await mkdtemp(join(tmpdir(), "dotfiles-updates-"));

  try {
    const home = join(root, "home & space");
    await mkdir(home);

    for (const profile of ["workstation", "workstation personal", "devbox", "devbox personal"]) {
      const render = (target: string) => {
        const result = spawnSync(
          "chezmoi",
          [
            "--source",
            join(repoRoot, "chezmoi"),
            "--destination",
            home,
            "--override-data",
            JSON.stringify(templateData(profile)),
            "cat",
            join(home, target),
          ],
          {
            encoding: "utf8",
            env: { ...process.env, HOME: home, XDG_CONFIG_HOME: join(root, "config") },
          },
        );

        assert.equal(result.status, 0, result.stderr);

        return result.stdout;
      };

      const plist = join(root, "update.plist");
      await writeFile(plist, render(`Library/LaunchAgents/${updateLabel}.plist`));

      const parsed = spawnSync("plutil", ["-convert", "json", "-o", "-", plist], {
        encoding: "utf8",
      });

      assert.equal(parsed.status, 0, parsed.stderr);
      const job = Schema.decodeSync(RenderedJob)(parsed.stdout);
      assert.equal(job.Label, "local.dotfiles.software-update");
      assert.equal(job.ProcessType, "Standard", "archive scans need timely reads from lsof");
      assert.equal(job.Disabled, true, "applying dotfiles alone must not enroll a scheduler");
      assert.equal(job.RunAtLoad, true);
      assert.equal(job.KeepAlive, undefined, "failures must not spin in a restart loop");
      assert.deepEqual(
        job.StartCalendarInterval,
        [0, 6, 12, 18].map((Hour) => ({ Hour, Minute: 0 })),
      );
      assert.deepEqual(job.ProgramArguments, [
        join(home, ".local/share/mise/installs/node/latest/bin/node"),
        join(repoRoot, "maintenance/run.ts"),
        "software-update",
        "--",
        join(home, ".local/share/mise/shims/topgrade"),
        "--config",
        join(home, ".config/topgrade.toml"),
        "--no-tmux",
        "--no-ask-retry",
        "--only",
        "brew_formula",
        "brew_cask",
        "github_cli_extensions",
        "custom_commands",
        "--notify-end",
        "on_failure",
        "--yes",
      ]);
      assert.equal(job.EnvironmentVariables.HOMEBREW_NO_UPGRADE_QUIT_CASKS, "1");
      assert.equal(job.EnvironmentVariables.HOMEBREW_NO_UPGRADE_AUTO_UPDATES_CASKS, undefined);
      assert.equal(job.EnvironmentVariables.HOMEBREW_NO_INSTALL_CLEANUP, "1");
      assert.equal(job.EnvironmentVariables.GIT_TERMINAL_PROMPT, "0");
      assert.ok(
        job.EnvironmentVariables.PATH.split(":").includes(join(home, ".local/bin")),
        "installed user harnesses must be available to scheduled agent sync",
      );
      const config = render(".config/topgrade.toml");
      assert.ok(!config.includes("no_self_update"));
      assert.ok(config.includes('"Stable Homebrew" = "brew developer off"'));
      const selection = config.split("\n").find((line) => line.startsWith("only = "));
      assert.ok(selection);
      assert.deepEqual(JSON.parse(selection.slice("only = ".length)), [
        "brew_formula",
        "brew_cask",
        "github_cli_extensions",
        "custom_commands",
      ]);
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

for (const loaded of [true, false]) {
  test(`status inspects a system updater and ${loaded ? "compares its plist" : "fails when neither domain is loaded"}`, async (t) => {
    const { manage, systemProbes, calls } = await scheduler(t, {
      systemPlist: true,
      loaded: loaded ? "system" : undefined,
    });

    const log = vi.spyOn(console, "log");
    const result = await manage("status");

    if (loaded) {
      assert.ok(Result.isSuccess(result));
      assert.match(log.mock.calls.flat().join("\n"), /match the on-disk plist/);
    } else {
      assert.ok(Result.isFailure(result));
      assert.match(String(result.failure), /not loaded in the GUI or system domain/);
    }

    assert.deepEqual(calls, [
      ...systemProbes,
      ...(loaded ? [["plutil", "-convert", "json", "-o", "-", systemPlist]] : []),
    ]);
  });
}
