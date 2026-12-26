import { Console, Effect, Schema } from "effect";
import { lstatSync, readFileSync, unlinkSync } from "node:fs";
import { join } from "node:path";
import { writeFileAtomic } from "../lib/atomic-write.ts";
import { CommandRunner } from "../lib/command.ts";
import { CliFailure, fail } from "../lib/program.ts";
import { equivalent, facts, templateData, type Pending } from "../profiles/selection.ts";

const Settings = Schema.fromJsonString(Schema.Record(Schema.String, Schema.Json));

const Gateway = Schema.fromJsonString(
  Schema.Struct({ keyCommand: Schema.NonEmptyString, baseUrl: Schema.NonEmptyString }),
);

const environment = Schema.Record(Schema.String, Schema.Json);

function owned(path: string, directory = false) {
  const info = lstatSync(path, { throwIfNoEntry: false });

  return (
    info &&
    (directory ? info.isDirectory() : info.isFile() && info.nlink === 1) &&
    info.uid === process.getuid?.() &&
    !(info.mode & 0o022)
  );
}

function cleanSettings(home: string, removePersonal: boolean, removeGateway: boolean) {
  const path = join(home, ".claude/settings.json");
  const config = join(home, ".config/dotfiles");
  const kept: Array<string> = [];

  if (!lstatSync(path, { throwIfNoEntry: false })) {
    return kept;
  }

  if (!owned(join(home, ".claude"), true) || !owned(path)) {
    return [path];
  }

  const before = readFileSync(path, "utf8");
  const settings = Schema.decodeSync(Settings)(before);
  const localPath = join(config, "claude-settings.json");

  const local = lstatSync(localPath, { throwIfNoEntry: false })
    ? Schema.decodeSync(Settings)(readFileSync(localPath, "utf8"))
    : {};

  const env = Schema.decodeUnknownSync(environment)(settings.env ?? {});
  const overrides = Schema.decodeUnknownSync(environment)(local.env ?? {});
  const next = { ...settings, env: { ...env } };

  if (removePersonal && Object.hasOwn(env, "ENABLE_CLAUDEAI_MCP_SERVERS")) {
    if (
      env.ENABLE_CLAUDEAI_MCP_SERVERS === "false" &&
      !Object.hasOwn(overrides, "ENABLE_CLAUDEAI_MCP_SERVERS")
    ) {
      delete next.env.ENABLE_CLAUDEAI_MCP_SERVERS;
    } else {
      kept.push("Claude MCP preference");
    }
  }

  if (
    removeGateway &&
    (Object.hasOwn(settings, "apiKeyHelper") || Object.hasOwn(env, "ANTHROPIC_BASE_URL"))
  ) {
    const gatewayPath = join(config, "gatewai.json");

    const gateway = owned(gatewayPath)
      ? Schema.decodeSync(Gateway)(readFileSync(gatewayPath, "utf8"))
      : undefined;

    if (
      gateway &&
      gateway.keyCommand === settings.apiKeyHelper &&
      gateway.baseUrl.replace(/\/v1$/, "") === env.ANTHROPIC_BASE_URL &&
      !Object.hasOwn(local, "apiKeyHelper") &&
      !Object.hasOwn(overrides, "ANTHROPIC_BASE_URL")
    ) {
      Reflect.deleteProperty(next, "apiKeyHelper");
      delete next.env.ANTHROPIC_BASE_URL;
    } else {
      kept.push("Claude gateway settings");
    }
  }

  if (JSON.stringify({ ...settings, env }) !== JSON.stringify(next)) {
    if (readFileSync(path, "utf8") !== before) {
      throw new Error("settings changed during cleanup");
    }

    writeFileAtomic(path, `${JSON.stringify(next, null, 2)}\n`);
  }

  return kept;
}

export const cleanupPersonal = Effect.fn("cleanupPersonal")(function* (
  home: string,
  source: string,
  change: Pending,
) {
  const from = equivalent(change.from);
  const before = facts(from);
  const after = facts(change.to);
  const removePersonal = before.personal && !after.personal;
  const removeGateway = before.personalHost && !after.personalHost;

  if (process.platform === "darwin" && before.devbox && !after.devbox) {
    yield* Console.warn(
      "Photos analysis remains disabled. To restore it, run launchctl enable gui/$(id -u)/com.apple.photoanalysisd",
    );
  }

  if (
    process.platform === "darwin" &&
    (before.workstation || before.personalHost) &&
    !(after.workstation || after.personalHost)
  ) {
    yield* Console.warn(
      "Review the retained Ghostty settings at ~/Library/Application Support/com.mitchellh.ghostty/config",
    );
  }

  if (process.platform === "linux" && !before.managed && after.managed) {
    yield* Console.warn(
      "An enabled maintenance timer keeps running. To stop it, run mise run maintenance:disable",
    );
  }

  if (!removePersonal && !removeGateway) {
    return;
  }

  const kept = yield* Effect.try({
    try: () => cleanSettings(home, removePersonal, removeGateway),
    catch: (cause) =>
      new CliFailure({
        exitCode: 1,
        message: "Cannot compare Claude settings; inspect local fragments before retrying",
        cause,
      }),
  });

  for (const name of kept) {
    yield* Console.warn(`Kept modified or unverified ${name}; review manually`);
  }

  if (!removeGateway || process.platform !== "darwin") {
    return;
  }

  const directory = join(home, "Library/LaunchAgents");
  const path = join(directory, "local.dotfiles.opencode.plist");

  const exists = yield* Effect.try({
    try: () => lstatSync(path, { throwIfNoEntry: false }) !== undefined,
    catch: (cause) =>
      new CliFailure({ exitCode: 1, message: `Cannot inspect startup plist: ${path}`, cause }),
  });

  if (!exists) {
    return;
  }

  const runner = yield* CommandRunner;

  const expected = yield* runner.run("chezmoi", [
    "--source",
    source,
    "--destination",
    home,
    "--override-data",
    JSON.stringify(templateData(from)),
    "cat",
    path,
  ]);

  if (expected.status !== 0) {
    return yield* fail(`Cannot render the previous startup plist: ${path}`);
  }

  const removed = yield* Effect.try(() => {
    if (
      !owned(join(home, "Library"), true) ||
      !owned(directory, true) ||
      !owned(path) ||
      readFileSync(path, "utf8") !== expected.stdout
    ) {
      return false;
    }

    unlinkSync(path);

    return true;
  });

  if (!removed) {
    yield* Console.warn(`Kept modified or unverified ${path}; review manually`);
  }
});
