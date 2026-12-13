import { Cause, Console, Effect, Exit, Option, Schedule, Schema } from "effect";
import { join } from "node:path";
import { CommandRunner, type CommandError } from "../command.ts";
import { errorMessage } from "../diagnostics.ts";
import { CliFailure, fail, isCliFailure } from "../program.ts";

export const HttpsUrl = Schema.String.pipe(Schema.check(Schema.isPattern(/^https:\/\/[^\s"]+$/)));

const AppBundleInfoSchema = Schema.Struct({
  CFBundleIdentifier: Schema.String,
  CFBundleVersion: Schema.optional(Schema.String),
  CFBundleShortVersionString: Schema.optional(Schema.String),
  SUFeedURL: Schema.optional(HttpsUrl),
});

type AppBundleInfo = typeof AppBundleInfoSchema.Type;

export type DmgInstallOptions = {
  readonly url: string;
  readonly target: string;
  readonly tempPrefix: string;
  readonly dmgName: string;
  readonly label: string;
  readonly bundleId: string;
  readonly teamId: string;
  readonly signer: string;
  readonly replaceExisting: boolean;
  readonly verifyInfo?: (info: AppBundleInfo) => Effect.Effect<void, CliFailure>;
};

const commandTimeoutMs = 30_000;
const downloadTimeoutMs = 600_000;
const downloadRetries = 2;
const transientCurlExits: ReadonlySet<number> = new Set([6, 7, 18, 28, 35, 52, 55, 56]);

export const runChecked = Effect.fnUntraced(function* (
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

export const readAppBundleInfo = Effect.fn("readAppBundleInfo")(function* (appPath: string) {
  const result = yield* (yield* CommandRunner).run(
    "plutil",
    ["-convert", "json", "-o", "-", join(appPath, "Contents/Info.plist")],
    { timeoutMs: commandTimeoutMs },
  );

  if (result.status !== 0) {
    return Option.none();
  }

  return Schema.decodeOption(Schema.fromJsonString(AppBundleInfoSchema))(result.stdout);
});

const verifyAppBundle = Effect.fn("verifyAppBundle")(function* (
  appPath: string,
  options: Pick<DmgInstallOptions, "bundleId" | "label" | "signer" | "teamId">,
) {
  const info = yield* readAppBundleInfo(appPath);

  if (Option.isNone(info) || info.value.CFBundleIdentifier !== options.bundleId) {
    return yield* fail(
      `the ${options.label} disk image holds an app that is not ${options.bundleId}`,
    );
  }

  yield* runChecked("codesign", ["--verify", "--deep", "--strict", appPath], 120_000);
  const details = yield* runChecked("codesign", ["-dv", appPath]);

  if (!new RegExp(`^TeamIdentifier=${options.teamId}$`, "m").test(details.stderr)) {
    return yield* fail(`the ${options.label} disk image is not signed by ${options.signer}`);
  }

  return info.value;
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

const isTransientDownloadFailure = (error: CliFailure | CommandError) =>
  isCliFailure(error) && transientCurlExits.has(error.exitCode);

const downloadImage = (url: string, image: string, label: string) =>
  fetchImage(url, image).pipe(
    Effect.tapError((error) =>
      isTransientDownloadFailure(error)
        ? Console.error(`${label} download interrupted: ${error.message}`)
        : Effect.void,
    ),
    Effect.retry({
      times: downloadRetries,
      schedule: Schedule.spaced("1 second"),
      while: isTransientDownloadFailure,
    }),
    Effect.catchTag("CliFailure", (error) => fail(error.message)),
  );

const replaceApp = Effect.fnUntraced(function* (target: string, staged: string, previous: string) {
  yield* runChecked("mv", [target, previous]);
  const install = yield* Effect.exit(runChecked("mv", [staged, target]));

  if (Exit.isSuccess(install)) {
    return;
  }

  const restore = yield* Effect.exit(runChecked("mv", [previous, target], 60_000));

  if (Exit.isSuccess(restore)) {
    return yield* Effect.failCause(install.cause);
  }

  return yield* new CliFailure({
    exitCode: 1,
    message: `${errorMessage(Cause.squash(install.cause))}; rollback failed: ${errorMessage(Cause.squash(restore.cause))}. Check ${previous} before retrying.`,
    cause: Cause.combine(install.cause, restore.cause),
  });
});

export const installAppFromDmg = Effect.fn("installAppFromDmg")(function* (
  options: DmgInstallOptions,
) {
  const runner = yield* CommandRunner;
  const work = (yield* runChecked("mktemp", ["-d", "-t", options.tempPrefix])).stdout.trim();
  const image = join(work, options.dmgName);
  const mount = join(work, "mount");
  const staged = `${options.target}.new`;
  const previous = `${options.target}.old`;

  return yield* Effect.gen(function* () {
    yield* downloadImage(options.url, image, options.label);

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
      return yield* fail(`the ${options.label} disk image holds no app`);
    }

    const info = yield* verifyAppBundle(join(mount, name), options);

    if (options.verifyInfo !== undefined) {
      yield* options.verifyInfo(info);
    }

    yield* runChecked("rm", ["-rf", staged, ...(options.replaceExisting ? [previous] : [])]);
    yield* runChecked("ditto", [join(mount, name), staged], 300_000);

    if (options.replaceExisting) {
      yield* replaceApp(options.target, staged, previous).pipe(Effect.uninterruptible);

      yield* runChecked("rm", ["-rf", previous]);
    } else {
      yield* runChecked("mv", [staged, options.target]).pipe(Effect.uninterruptible);
    }

    return info;
  }).pipe(
    Effect.scoped,
    Effect.ensuring(
      runner.run("rm", ["-rf", work, staged], { timeoutMs: 60_000 }).pipe(Effect.ignore),
    ),
  );
});
