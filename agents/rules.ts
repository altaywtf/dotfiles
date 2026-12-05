import { Console, Effect, FileSystem, Option, Schema } from "effect";
import parseFrontmatter from "front-matter";
import { dirname, join } from "node:path";
import { CommandRunner } from "../lib/command.ts";

const HttpsUrl = Schema.NonEmptyString.pipe(Schema.check(Schema.isPattern(/^https:\/\/[^\s]+$/)));

const RuleSourceConfig = Schema.Struct({
  version: Schema.Literal(1),
  sources: Schema.NonEmptyArray(HttpsUrl),
});

class RuleConfigurationFailure extends Schema.TaggedError<
  RuleConfigurationFailure,
  { readonly brand: unique symbol }
>()("RuleConfigurationFailure", { message: Schema.String }) {}

export class RuleContentFailure extends Schema.TaggedError<
  RuleContentFailure,
  { readonly brand: unique symbol }
>()("RuleContentFailure", { message: Schema.String }) {}

export class RuleRefreshUnavailable extends Schema.TaggedError<
  RuleRefreshUnavailable,
  { readonly brand: unique symbol }
>()("RuleRefreshUnavailable", { message: Schema.String }) {}

export type RuleRuntime = {
  readonly fetch: (url: string) => Effect.Effect<string, RuleRefreshUnavailable>;
  readonly scan: (
    contents: string,
  ) => Effect.Effect<
    void,
    RuleContentFailure | RuleRefreshUnavailable,
    FileSystem.FileSystem | CommandRunner
  >;
};

export const parseRuleSourceConfig = Effect.fn("parseRuleSourceConfig")(function* (
  contents: string,
) {
  return yield* Schema.decodeEffect(Schema.fromJsonString(RuleSourceConfig), {
    errors: "all",
    onExcessProperty: "error",
  })(contents).pipe(
    Effect.mapError(
      (error) =>
        new RuleConfigurationFailure({
          message: `agent rule source config is invalid: ${error.message}`,
        }),
    ),
  );
});

export const stripFrontmatter = Effect.fn("stripFrontmatter")(function* (
  source: string,
  contents: string,
) {
  const text = contents.replaceAll(/\r\n?/g, "\n").trim();

  if (text !== "---" && !text.startsWith("---\n")) {
    return text;
  }

  if (!parseFrontmatter.test(text)) {
    return yield* new RuleContentFailure({
      message: `agent rule source has unterminated frontmatter: ${source}`,
    });
  }

  return yield* Effect.try({
    try: () => parseFrontmatter(text).body.trim(),
    catch: (error) =>
      new RuleContentFailure({
        message: `agent rule source has invalid frontmatter: ${source}: ${error instanceof Error ? error.message : String(error)}`,
      }),
  });
});

const normalizeRuleSource = Effect.fn("normalizeRuleSource")(function* (
  source: string,
  contents: string,
) {
  const normalized = yield* stripFrontmatter(source, contents);

  if (normalized.length === 0) {
    return yield* new RuleContentFailure({ message: `agent rule source is empty: ${source}` });
  }

  return normalized;
});

export const composeRuleSources = Effect.fn("composeRuleSources")(function* (
  sources: ReadonlyArray<{ readonly contents: string; readonly source: string }>,
) {
  const fragments = yield* Effect.forEach(sources, ({ contents, source }) =>
    normalizeRuleSource(source, contents),
  );

  const contents = `${fragments.join("\n\n")}\n`;

  if (!contents.startsWith("## ")) {
    return yield* new RuleContentFailure({
      message: "composed agent rules must start with a ## heading",
    });
  }

  return contents;
});

const fetchRuleSource = Effect.fn("fetchRuleSource")((url: string) =>
  Effect.tryPromise({
    try: async (signal) => {
      const response = await fetch(url, {
        headers: { "user-agent": "dotfiles-agent-rules" },
        signal,
      });

      if (!response.ok) {
        throw new Error(`HTTP ${response.status}`);
      }

      return response.text();
    },
    catch: (error) =>
      new RuleRefreshUnavailable({
        message: `cannot fetch agent rule source: ${url}: ${error instanceof Error ? error.message : String(error)}`,
      }),
  }).pipe(
    Effect.timeoutOrElse({
      duration: "10 seconds",
      orElse: () =>
        Effect.fail(
          new RuleRefreshUnavailable({
            message: `cannot fetch agent rule source: ${url}: timed out after 10 seconds`,
          }),
        ),
    }),
  ),
);

const scanRulesForSecrets = Effect.fn("scanRulesForSecrets")(function* (contents: string) {
  const fs = yield* FileSystem.FileSystem;
  const runner = yield* CommandRunner;

  const result = yield* Effect.scoped(
    Effect.gen(function* () {
      const directory = yield* fs.makeTempDirectoryScoped({ prefix: "dotfiles-agent-rules." });
      yield* fs.writeFileString(join(directory, "agents.md"), contents, { mode: 0o600 });

      return yield* runner.run("gitleaks", [
        "dir",
        "--redact",
        "--exit-code",
        "183",
        "--no-banner",
        "--log-level",
        "error",
        directory,
      ]);
    }),
  ).pipe(
    Effect.mapError(
      () => new RuleRefreshUnavailable({ message: "agent rule secret validation is unavailable" }),
    ),
  );

  if (result.status === 183) {
    return yield* new RuleContentFailure({
      message: "fetched agent rules contain a possible secret",
    });
  }

  if (result.status !== 0) {
    return yield* new RuleRefreshUnavailable({
      message: "agent rule secret validation is unavailable",
    });
  }
});

export const liveRuleRuntime: RuleRuntime = {
  fetch: fetchRuleSource,
  scan: scanRulesForSecrets,
};

const readRequiredFile = Effect.fn("readRequiredAgentRuleFile")(function* (
  path: string,
  label: string,
) {
  const fs = yield* FileSystem.FileSystem;

  return yield* fs
    .readFileString(path)
    .pipe(
      Effect.mapError(
        () => new RuleConfigurationFailure({ message: `cannot read ${label}: ${path}` }),
      ),
    );
});

const readCachedRules = Effect.fn("readCachedAgentRules")(function* (path: string) {
  const fs = yield* FileSystem.FileSystem;

  if (!(yield* fs.exists(path))) {
    return Option.none<string>();
  }

  const untrusted = new RuleConfigurationFailure({
    message: `agent rule cache is not an owner-only regular file: ${path}`,
  });

  const symlink = yield* fs.readLink(path).pipe(
    Effect.as(true),
    Effect.orElseSucceed(() => false),
  );

  if (symlink) {
    return yield* untrusted;
  }

  const info = yield* fs
    .stat(path)
    .pipe(
      Effect.mapError(
        () => new RuleConfigurationFailure({ message: `cannot read agent rule cache: ${path}` }),
      ),
    );

  const uid = process.getuid?.();
  const owner = Option.getOrUndefined(info.uid);

  if (
    info.type !== "File" ||
    (info.mode & 0o022) !== 0 ||
    (uid !== undefined && owner !== undefined && owner !== uid)
  ) {
    return yield* untrusted;
  }

  const contents = yield* fs
    .readFileString(path)
    .pipe(
      Effect.mapError(
        () => new RuleConfigurationFailure({ message: `cannot read agent rule cache: ${path}` }),
      ),
    );

  return Option.some(contents);
});

const validateCachedRules = Effect.fn("validateCachedAgentRules")(function* (
  path: string,
  contents: string,
) {
  yield* composeRuleSources([{ source: path, contents }]);
});

const writeCache = Effect.fn("writeAgentRuleCache")(function* (path: string, contents: string) {
  const fs = yield* FileSystem.FileSystem;
  yield* fs.makeDirectory(dirname(path), { recursive: true, mode: 0o700 }).pipe(
    Effect.mapError(
      () =>
        new RuleRefreshUnavailable({
          message: "cannot create the machine-local agent rule cache",
        }),
    ),
  );

  return yield* Effect.scoped(
    Effect.gen(function* () {
      const directory = yield* fs.makeTempDirectoryScoped({
        directory: dirname(path),
        prefix: ".agent-rules.",
      });

      const temporaryPath = join(directory, "agent-rules.md");
      yield* fs.writeFileString(temporaryPath, contents, { mode: 0o600 });
      yield* fs.rename(temporaryPath, path);
    }),
  ).pipe(
    Effect.mapError(
      () =>
        new RuleRefreshUnavailable({ message: "cannot update the machine-local agent rule cache" }),
    ),
  );
});

export const refreshAgentRules = Effect.fn("refreshAgentRules")(function* (
  repoRoot: string,
  cachePath: string,
  options: { readonly offline?: boolean; readonly runtime?: RuleRuntime } = {},
) {
  const configPath = join(repoRoot, "agents/rules/shared.json");

  const config = yield* readRequiredFile(configPath, "agent rule source config").pipe(
    Effect.flatMap(parseRuleSourceConfig),
  );

  if (options.offline) {
    const existing = yield* readCachedRules(cachePath);

    if (Option.isNone(existing)) {
      return yield* new RuleRefreshUnavailable({
        message: `agent rule cache is unavailable: ${cachePath}`,
      });
    }

    yield* validateCachedRules(cachePath, existing.value);

    return "offline" as const;
  }

  const existing = yield* readCachedRules(cachePath).pipe(
    Effect.catchTag("RuleConfigurationFailure", (error) =>
      Console.warn(`${error.message}; refreshing from configured sources`).pipe(
        Effect.as(Option.none()),
      ),
    ),
  );

  const useCache = Effect.fn("useCachedAgentRules")(function* (error?: RuleRefreshUnavailable) {
    if (Option.isNone(existing)) {
      return yield* new RuleRefreshUnavailable({
        message: `${error ? `${error.message}; ` : ""}agent rule cache is unavailable: ${cachePath}`,
      });
    }

    yield* validateCachedRules(cachePath, existing.value);

    if (error) {
      yield* Console.warn(`${error.message}; using the machine-local cache`);
    }

    return "offline" as const;
  });

  const runtime = options.runtime ?? liveRuleRuntime;

  const fetched = yield* Effect.forEach(config.sources, (source) =>
    runtime.fetch(source).pipe(Effect.map((contents) => ({ source, contents }))),
  ).pipe(
    Effect.asSome,
    Effect.catchTag("RuleRefreshUnavailable", (error) =>
      useCache(error).pipe(Effect.as(Option.none())),
    ),
  );

  if (Option.isNone(fetched)) {
    return "offline" as const;
  }

  const contents = yield* composeRuleSources(fetched.value);

  const scanned = yield* runtime.scan(contents).pipe(
    Effect.as(true),
    Effect.catchTag("RuleRefreshUnavailable", (error) => useCache(error).pipe(Effect.as(false))),
  );

  if (!scanned) {
    return "offline" as const;
  }

  if (Option.isSome(existing) && contents === existing.value) {
    return "current" as const;
  }

  const written = yield* writeCache(cachePath, contents).pipe(
    Effect.as(true),
    Effect.catchTag("RuleRefreshUnavailable", (error) => useCache(error).pipe(Effect.as(false))),
  );

  return written ? ("updated" as const) : ("offline" as const);
});
