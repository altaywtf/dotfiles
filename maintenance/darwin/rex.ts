import { NodeServices } from "@effect/platform-node";
import { Console, Effect, Layer, Option, Schedule, Schema } from "effect";
import { homedir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { CommandRunner } from "../../lib/command.ts";
import { fail, isCliFailure, runMain } from "../../lib/program.ts";

const rexBundleId = "com.superlogical.rex";
export const rexTeamId = "AG92C3PT77";

const BuildNumber = Schema.NumberFromString.pipe(
  Schema.check(Schema.isInt(), Schema.isGreaterThan(0)),
);

const HttpsUrl = Schema.String.pipe(Schema.check(Schema.isPattern(/^https:\/\/[^\s"]+$/)));

const AppInfo = Schema.Struct({
  CFBundleIdentifier: Schema.String,
  CFBundleVersion: BuildNumber,
  SUFeedURL: Schema.optional(HttpsUrl),
});

const Release = Schema.Struct({ build: BuildNumber, url: HttpsUrl });

type RexApp = { path: string; build: number; feed: string | undefined };

export type RexRelease = typeof Release.Type;

export type RexStatus =
  | { state: "absent" }
  | { state: "current"; app: RexApp }
  | { state: "behind"; app: RexApp; latest: RexRelease; running: boolean };

const commandTimeoutMs = 30_000;
const downloadTimeoutMs = 600_000;
const downloadRetries = 2;
const transientCurlExits: ReadonlySet<number> = new Set([6, 7, 18, 28, 35, 52, 55, 56]);

const runChecked = Effect.fnUntraced(function* (
  command: string,
  args: ReadonlyArray<string>,
  timeoutMs: number = commandTimeoutMs,
) {
  const result = yield* (yield* CommandRunner).run(command, args, { timeoutMs });

  if (result.status !== 0) {
    return yield* fail(
      `${command} ${args[0] ?? ""} exited ${result.status}: ${result.stderr.trim()}`.trim(),
    );
  }

  return result;
});

const readAppInfo = Effect.fn("readAppInfo")(function* (app: string) {
  const result = yield* (yield* CommandRunner).run(
    "plutil",
    ["-convert", "json", "-o", "-", join(app, "Contents/Info.plist")],
    { timeoutMs: commandTimeoutMs },
  );

  if (result.status !== 0) {
    return Option.none();
  }

  return Schema.decodeOption(Schema.fromJsonString(AppInfo))(result.stdout);
});

export function parseLatestRelease(appcast: string): RexRelease | undefined {
  const releases = [...appcast.matchAll(/<item>([\s\S]*?)<\/item>/g)].flatMap(([, item]) =>
    Schema.decodeUnknownOption(Release)({
      build: /<sparkle:version>\s*([^<\s]+)\s*<\/sparkle:version>/.exec(item ?? "")?.[1],
      url: /<enclosure\b[^>]*\burl="([^"]+)"/.exec(item ?? "")?.[1],
    }).pipe(Option.toArray),
  );

  return releases.reduce<RexRelease | undefined>(
    (best, release) => (best === undefined || release.build > best.build ? release : best),
    undefined,
  );
}

const managedApp = "/Applications/Rex.app";
export const rexCli = join(homedir(), ".local/bin/rex");

const findRexApp = Effect.fn("findRexApp")(function* () {
  const info = yield* readAppInfo(managedApp);

  return Option.isSome(info) && info.value.CFBundleIdentifier === rexBundleId
    ? { path: managedApp, build: info.value.CFBundleVersion, feed: info.value.SUFeedURL }
    : undefined;
});

const rexStatus = Effect.fn("rexStatus")(function* () {
  const app = yield* findRexApp();

  if (app === undefined) {
    return { state: "absent" } satisfies RexStatus;
  }

  if (app.feed === undefined) {
    return yield* fail(`${app.path} names no HTTPS update feed`);
  }

  const appcast = yield* runChecked("curl", ["-fsSL", "--max-time", "60", app.feed]);
  const latest = parseLatestRelease(appcast.stdout);

  if (latest === undefined) {
    return yield* fail(`the Rex update feed lists no usable release: ${app.feed}`);
  }

  if (app.build >= latest.build) {
    return { state: "current", app } satisfies RexStatus;
  }

  const running = yield* (yield* CommandRunner).run(
    "pgrep",
    ["-qf", `${app.path}/Contents/MacOS/`],
    { timeoutMs: commandTimeoutMs },
  );

  return { state: "behind", app, latest, running: running.status === 0 } satisfies RexStatus;
});

function describeStatus(status: RexStatus): string {
  switch (status.state) {
    case "absent":
      return "Rex is not installed";
    case "current":
      return `Rex build ${status.app.build} is current`;
    case "behind":
      return `Rex build ${status.app.build} is behind ${status.latest.build}${status.running ? "; the running app installs it" : ""}`;
  }
}

const verifyBundle = Effect.fn("verifyBundle")(function* (app: string) {
  const info = yield* readAppInfo(app);

  if (Option.isNone(info) || info.value.CFBundleIdentifier !== rexBundleId) {
    return yield* fail(`the Rex disk image holds an app that is not ${rexBundleId}`);
  }

  yield* runChecked("codesign", ["--verify", "--deep", "--strict", app], 120_000);
  const details = yield* runChecked("codesign", ["-dv", app]);

  if (!new RegExp(`^TeamIdentifier=${rexTeamId}$`, "m").test(details.stderr)) {
    return yield* fail("the Rex disk image is not signed by Superlogical");
  }

  return info.value.CFBundleVersion;
});

const fetchImage = Effect.fnUntraced(function* (url: string, image: string) {
  const result = yield* (yield* CommandRunner).run(
    "curl",
    ["-fsSL", "--continue-at", "-", "--max-time", "540", "-o", image, url],
    { timeoutMs: downloadTimeoutMs },
  );

  if (result.status !== 0) {
    return yield* fail(
      `curl -fsSL exited ${result.status}: ${result.stderr.trim()}`,
      result.status,
    );
  }
});

const isTransientDownloadFailure = (error: unknown) =>
  isCliFailure(error) && transientCurlExits.has(error.exitCode);

const downloadImage = (url: string, image: string) =>
  fetchImage(url, image).pipe(
    Effect.tapError((error) =>
      isTransientDownloadFailure(error)
        ? Console.error(`Rex download interrupted: ${error.message}`)
        : Effect.void,
    ),
    Effect.retry({
      times: downloadRetries,
      schedule: Schedule.spaced("1 second"),
      while: isTransientDownloadFailure,
    }),
    Effect.catchTag("CliFailure", (error) => fail(error.message)),
  );

const installRelease = Effect.fn("installRelease")(function* (release: RexRelease, target: string) {
  const runner = yield* CommandRunner;
  const work = (yield* runChecked("mktemp", ["-d", "-t", "rex-update"])).stdout.trim();
  const image = join(work, "rex.dmg");
  const mount = join(work, "mount");
  const staged = `${target}.new`;
  const previous = `${target}.old`;

  yield* Effect.gen(function* () {
    yield* downloadImage(release.url, image);

    yield* Effect.acquireRelease(
      runChecked(
        "hdiutil",
        ["attach", "-nobrowse", "-readonly", "-quiet", "-mountpoint", mount, image],
        120_000,
      ),
      () =>
        runner
          .run("hdiutil", ["detach", "-quiet", "-force", mount], { timeoutMs: 60_000 })
          .pipe(Effect.ignore),
    );

    const listing = yield* runChecked("ls", ["-1", mount]);
    const name = listing.stdout.split("\n").find((entry) => entry.endsWith(".app"));

    if (name === undefined) {
      return yield* fail("the Rex disk image holds no app");
    }

    const build = yield* verifyBundle(join(mount, name));

    if (build !== release.build) {
      return yield* fail(`the Rex disk image holds build ${build}, not ${release.build}`);
    }

    yield* runChecked("rm", ["-rf", staged, previous]);
    yield* runChecked("ditto", [join(mount, name), staged], 300_000);
    yield* runChecked("mv", [target, previous]);

    yield* runChecked("mv", [staged, target]).pipe(
      Effect.onError(() =>
        runner.run("mv", [previous, target], { timeoutMs: 60_000 }).pipe(Effect.ignore),
      ),
      Effect.uninterruptible,
    );

    yield* runChecked("rm", ["-rf", previous]);
  }).pipe(
    Effect.scoped,
    Effect.ensuring(
      runner.run("rm", ["-rf", work, staged], { timeoutMs: 60_000 }).pipe(Effect.ignore),
    ),
  );
});

function summarizeStatus(status: RexStatus) {
  switch (status.state) {
    case "absent":
      return { state: status.state };
    case "current":
      return { state: status.state, build: status.app.build };
    case "behind":
      return {
        state: status.state,
        build: status.app.build,
        latest: status.latest.build,
        running: status.running,
      };
  }
}

const setUpTerminfo = Effect.fn("setUpTerminfo")(function* () {
  const cli = yield* (yield* CommandRunner).run("test", ["-x", rexCli], {
    timeoutMs: commandTimeoutMs,
  });

  if (cli.status !== 0) {
    yield* Console.log(`Rex terminfo skipped: ${rexCli} is missing until Rex first opens`);

    return;
  }

  const setup = yield* runChecked(rexCli, ["terminfo", "setup", "--color", "never"]);
  yield* Console.log(setup.stdout.trim());
});

export const RexCheck = Schema.Struct({
  state: Schema.Literals(["absent", "current", "behind"]),
});

export const updateRex = Effect.fn("updateRex")(function* (apply: boolean) {
  const status = yield* rexStatus();

  if (!apply) {
    yield* Console.log(JSON.stringify(summarizeStatus(status)));

    return status;
  }

  yield* Console.log(describeStatus(status));

  if (status.state === "behind" && !status.running) {
    yield* installRelease(status.latest, status.app.path);
    yield* Console.log(`Installed Rex build ${status.latest.build} at ${status.app.path}`);
  }

  if (status.state !== "absent") {
    yield* setUpTerminfo();
  }

  return status;
});

const main = Effect.gen(function* () {
  const args = process.argv.slice(2);

  if (
    process.platform !== "darwin" ||
    process.getuid?.() === 0 ||
    args.some((arg) => arg !== "--check")
  ) {
    return yield* fail("Usage (as the owning macOS user): rex.ts [--check]", 2);
  }

  yield* updateRex(!args.includes("--check"));
}).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, NodeServices.layer)));

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  runMain(main);
}
