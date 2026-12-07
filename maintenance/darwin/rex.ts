import { NodeServices } from "@effect/platform-node";
import { Console, Effect, Layer, Option, Schema } from "effect";
import { homedir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { CommandRunner } from "../../lib/command.ts";
import {
  HttpsUrl,
  installAppFromDmg,
  readAppBundleInfo,
  runChecked,
} from "../../lib/darwin/dmg-app.ts";
import { fail, runMain } from "../../lib/program.ts";

const rexBundleId = "com.superlogical.rex";
export const rexTeamId = "AG92C3PT77";

const BuildNumber = Schema.NumberFromString.pipe(
  Schema.check(Schema.isInt(), Schema.isGreaterThan(0)),
);

const Release = Schema.Struct({ build: BuildNumber, url: HttpsUrl });

type RexApp = { path: string; build: number; feed: string | undefined };

export type RexRelease = typeof Release.Type;

export type RexStatus =
  | { state: "absent" }
  | { state: "current"; app: RexApp }
  | { state: "behind"; app: RexApp; latest: RexRelease; running: boolean };

const commandTimeoutMs = 30_000;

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

const parseBuild = (raw: string | undefined) =>
  raw === undefined ? Option.none() : Schema.decodeOption(BuildNumber)(raw);

const findRexApp = Effect.fn("findRexApp")(function* () {
  const info = yield* readAppBundleInfo(managedApp);

  if (Option.isNone(info) || info.value.CFBundleIdentifier !== rexBundleId) {
    return undefined;
  }

  const build = parseBuild(info.value.CFBundleVersion);

  return Option.isSome(build)
    ? { path: managedApp, build: build.value, feed: info.value.SUFeedURL }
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

const installRelease = Effect.fn("installRelease")(function* (release: RexRelease, target: string) {
  yield* installAppFromDmg({
    url: release.url,
    target,
    tempPrefix: "rex-update",
    dmgName: "rex.dmg",
    label: "Rex",
    bundleId: rexBundleId,
    teamId: rexTeamId,
    signer: "Superlogical",
    replaceExisting: true,
    verifyInfo: (info) =>
      Effect.gen(function* () {
        const build = parseBuild(info.CFBundleVersion);

        if (Option.isNone(build) || build.value !== release.build) {
          return yield* fail(
            `the Rex disk image holds build ${Option.isSome(build) ? build.value : "unknown"}, not ${release.build}`,
          );
        }
      }),
  });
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
