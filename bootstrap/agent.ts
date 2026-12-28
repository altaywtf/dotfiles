import { Console, Effect, Schema } from "effect";
import { spawnSync } from "node:child_process";
import { lstatSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { parse, stringify } from "smol-toml";
import { writeFileAtomic } from "../lib/atomic-write.ts";
import { CliFailure, fail } from "../lib/program.ts";

const AgentPackages = Schema.fromJsonString(
  Schema.Struct({ "@steipete/summarize": Schema.NonEmptyString }),
);

const PackageManager = Schema.fromJsonString(
  Schema.Struct({
    packageManager: Schema.TemplateLiteralParser(["pnpm@", Schema.NonEmptyString]),
  }),
);

const configSchema = Schema.Struct({
  tools: Schema.Struct({
    node: Schema.String,
    "github:anomalyco/tear": Schema.optionalKey(Schema.String),
  }),
  settings: Schema.optionalKey(
    Schema.Struct({ trusted_config_paths: Schema.Array(Schema.String) }),
  ),
});

function planRuntime(home: string, action: "diff" | "apply" | "check") {
  const changes: Array<string> = [];
  const operations: Array<() => void> = [];
  const node = readFileSync(join(import.meta.dirname, "../.node-version"), "utf8").trim();
  const tool = "github:anomalyco/tear";

  const [, pnpm] = Schema.decodeSync(PackageManager)(
    readFileSync(join(import.meta.dirname, "../package.json"), "utf8"),
  ).packageManager;

  const { tools } = Schema.decodeUnknownSync(
    Schema.Struct({ tools: Schema.Struct({ [tool]: Schema.String }) }),
  )(
    parse(
      readFileSync(join(import.meta.dirname, "../chezmoi/.chezmoitemplates/mise.toml"), "utf8"),
    ),
  );

  const tear = tools[tool];

  const packages = Schema.decodeSync(AgentPackages)(
    readFileSync(join(import.meta.dirname, "agent.json"), "utf8"),
  );

  const config = join(home, ".config/mise/config.toml");
  const bin = join(home, ".local/share/mise/installs/node", node, "bin");

  for (const path of [join(home, ".config"), join(home, ".config/mise"), config]) {
    const info = lstatSync(path, { throwIfNoEntry: false });

    if (
      info &&
      (info.uid !== process.getuid?.() ||
        info.mode & 0o022 ||
        (path === config ? !info.isFile() : !info.isDirectory()))
    ) {
      throw new Error(`Unsafe path: ${path}`);
    }
  }

  const existing = lstatSync(config, { throwIfNoEntry: false })
    ? Schema.decodeUnknownSync(configSchema, { onExcessProperty: "error" })(
        parse(readFileSync(config, "utf8")),
      )
    : undefined;

  const run = (tool: string, args: Array<string>) => {
    const result = spawnSync(tool, args, {
      cwd: home,
      stdio: "ignore",
      env: { ...process.env, PATH: `${bin}:${process.env.PATH}`, CI: "true" },
      timeout: 180_000,
    });

    if (result.status !== 0) {
      throw new Error(`${tool} ${args[0]} failed`);
    }
  };

  const step = (label: string, operation: () => void) => {
    changes.push(label);

    operations.push(operation);
  };

  if (existing?.tools.node !== node || existing.tools[tool] !== tear) {
    step("mise.config", () =>
      writeFileAtomic(config, stringify({ ...existing, tools: { node, [tool]: tear } })),
    );
  }

  const tearBin = join(home, ".local/share/mise/installs/github-anomalyco-tear", tear, "tear");

  if (spawnSync(tearBin, ["--version"], { encoding: "utf8" }).stdout?.trim() !== `tear ${tear}`) {
    step("tear.install", () => run("mise", ["install", `${tool}@${tear}`]));
  }

  if (spawnSync(join(bin, "node"), ["-v"], { encoding: "utf8" }).stdout?.trim() !== `v${node}`) {
    step("node.install", () => run("mise", ["install", `node@${node}`]));
  }

  for (const [name, version, command] of [
    ["pnpm", pnpm, "pnpm"],
    ["@steipete/summarize", packages["@steipete/summarize"], "summarize"],
  ]) {
    const file = join(bin, "../lib/node_modules", name, "package.json");

    const installed = lstatSync(file, { throwIfNoEntry: false })
      ? Schema.decodeUnknownSync(Schema.Struct({ version: Schema.String }))(
          JSON.parse(readFileSync(file, "utf8")),
        ).version
      : undefined;

    if (installed !== version || !lstatSync(join(bin, command), { throwIfNoEntry: false })) {
      step(`${command}.install`, () =>
        run(join(bin, "npm"), ["install", "--global", `${name}@${version}`]),
      );
    }
  }

  if (
    changes.length ||
    ["node", "pnpm", "summarize", "tear"].some(
      (name) => !lstatSync(join(home, ".local/share/mise/shims", name), { throwIfNoEntry: false }),
    )
  ) {
    step("mise.reshim", () => run("mise", ["reshim"]));
  }

  if (
    action === "diff" &&
    !lstatSync(join(home, ".config/dotfiles/profile"), { throwIfNoEntry: false })
  ) {
    changes.push("profile.record");
  }

  return { changes, operations };
}

const runtimeFailure = (cause: unknown) =>
  new CliFailure({
    exitCode: 1,
    message: "Cannot reconcile agent runtime; check mise config, ownership and package installs",
    cause,
  });

export const agentRuntime = Effect.fn("agentRuntime")(function* (
  action: "diff" | "apply" | "check",
) {
  const home = process.env.HOME;

  if (process.platform !== "linux" || !home?.startsWith("/")) {
    return yield* fail("agent requires Linux and an absolute HOME");
  }

  const { changes, operations } = yield* Effect.try({
    try: () => planRuntime(home, action),
    catch: runtimeFailure,
  });

  if (action !== "apply") {
    yield* Console.log(JSON.stringify({ changes }));
  }

  if (action === "check" && changes.length) {
    return yield* fail("Agent runtime differs");
  }

  return {
    changes,
    apply: Effect.try({
      try: () => {
        for (const operation of operations) {
          operation();
        }
      },
      catch: runtimeFailure,
    }),
  };
});
