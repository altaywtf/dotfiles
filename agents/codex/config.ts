import { spawn } from "node:child_process";
import { Predicate, Schema } from "effect";
import { chmodSync, existsSync, mkdirSync, readFileSync, realpathSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import readline from "node:readline";
import { discoverCheckouts, projectTrustEdits, restrictCodexState } from "./projects.ts";

const RpcMessage = Schema.fromJsonString(
  Schema.Struct({
    id: Schema.optional(Schema.Finite),
    result: Schema.optional(Schema.Json),
    error: Schema.optional(Schema.Struct({ message: Schema.optional(Schema.String) })),
  }),
);

type RpcMessage = typeof RpcMessage.Type;

const Scalar = Schema.Union([
  Schema.Boolean,
  Schema.Null,
  Schema.Finite,
  Schema.String,
  Schema.Array(Schema.String),
  Schema.Record(Schema.String, Schema.String),
]);

type Scalar = typeof Scalar.Type;

const LocalSettings = Schema.fromJsonString(Schema.Record(Schema.String, Scalar));

export type ConfigEdit = { keyPath: string; value: Scalar; mergeStrategy: "replace" | "upsert" };

type ConfigRequest =
  | {
      method: "initialize";
      id: 0;
      params: { clientInfo: { name: string; title: string; version: string } };
    }
  | { method: "initialized"; params: Schema.JsonObject }
  | { method: "config/read"; id: 2; params: { includeLayers: true } }
  | {
      method: "config/batchWrite";
      id: 1;
      params: {
        edits: ReadonlyArray<ConfigEdit>;
        filePath: string;
        expectedVersion?: string | undefined;
      };
    };

type UserConfig = { projects: Readonly<Record<string, Schema.Json>> };

type PlanEdits = (user: UserConfig) => ReadonlyArray<ConfigEdit>;

const ConfigRead = Schema.Struct({
  layers: Schema.Array(
    Schema.Struct({
      name: Schema.Struct({ type: Schema.String, file: Schema.optional(Schema.String) }),
      version: Schema.String,
      config: Schema.Struct({
        projects: Schema.optional(Schema.Record(Schema.String, Schema.Json)),
      }),
    }),
  ),
});

const real = (path: string) => (existsSync(path) ? realpathSync(path) : resolve(path));

function userLayer(result: typeof ConfigRead.Type, configPath: string) {
  const layer = result.layers.find(
    (candidate) =>
      candidate.name.type === "user" &&
      candidate.name.file !== undefined &&
      real(candidate.name.file) === real(configPath),
  );

  return {
    version: layer?.version,
    user: { projects: layer?.config.projects ?? {} },
  };
}

function managedEdits(): Array<ConfigEdit> {
  return [
    { keyPath: "forced_login_method", value: null, mergeStrategy: "replace" },
    { keyPath: "model", value: "gpt-6.3-astra", mergeStrategy: "upsert" },
    { keyPath: "model_reasoning_effort", value: "medium", mergeStrategy: "upsert" },
    { keyPath: "service_tier", value: null, mergeStrategy: "replace" },
    { keyPath: "approval_policy", value: "on-request", mergeStrategy: "replace" },
    { keyPath: "approvals_reviewer", value: "auto_review", mergeStrategy: "replace" },
    { keyPath: "default_permissions", value: ":workspace", mergeStrategy: "replace" },
    { keyPath: "sandbox_mode", value: null, mergeStrategy: "replace" },
    { keyPath: "analytics.enabled", value: false, mergeStrategy: "upsert" },
    { keyPath: "feedback.enabled", value: false, mergeStrategy: "upsert" },
    { keyPath: "otel.metrics_exporter", value: "none", mergeStrategy: "upsert" },
    { keyPath: "features.fast_mode", value: null, mergeStrategy: "replace" },
    {
      keyPath: "features.context_management.experimental_mode",
      value: true,
      mergeStrategy: "upsert",
    },
    {
      keyPath: "features.multi_agent_v2.min_wait_timeout_ms",
      value: 120_000,
      mergeStrategy: "upsert",
    },
    {
      keyPath: "features.multi_agent_v2.default_wait_timeout_ms",
      value: 120_000,
      mergeStrategy: "upsert",
    },
    { keyPath: "features.goals", value: true, mergeStrategy: "upsert" },
    { keyPath: "features.memories", value: false, mergeStrategy: "upsert" },
  ];
}

function localEdits(path: string): Array<ConfigEdit> {
  if (!existsSync(path)) {
    return [];
  }

  let settings: typeof LocalSettings.Type;

  try {
    settings = Schema.decodeSync(LocalSettings)(readFileSync(path, "utf8"));
  } catch (error) {
    throw new Error(`${path} must be a JSON object of Codex key paths to values`, { cause: error });
  }

  return Object.entries(settings).map(([keyPath, value]) => ({
    keyPath,
    value,
    mergeStrategy: "upsert",
  }));
}

function codexHomePath(): string {
  return resolve(process.env.CODEX_HOME || join(process.env.HOME || "", ".codex"));
}

export async function writeConfigEdits(
  edits: ReadonlyArray<ConfigEdit> | PlanEdits,
  timeoutMs = 120_000,
): Promise<string> {
  const codexHome = codexHomePath();
  const configPath = resolve(process.env.CODEX_CONFIG_PATH || join(codexHome, "config.toml"));
  mkdirSync(dirname(configPath), { recursive: true, mode: 0o700 });

  const child = spawn(process.env.CODEX_BIN || "codex", ["app-server"], {
    env: { ...process.env, CODEX_HOME: codexHome },
    stdio: ["pipe", "pipe", "pipe"],
  });

  const lines = readline.createInterface({ input: child.stdout });
  let stderr = "";
  child.stderr.on("data", (chunk: Buffer) => {
    stderr += chunk.toString();
  });

  const send = (message: ConfigRequest) => child.stdin.write(`${JSON.stringify(message)}\n`);

  await new Promise<void>((finish, reject) => {
    let completed = false;
    let failure: Error | undefined;
    let escalation: NodeJS.Timeout | undefined;

    const fail = (error: Error) => {
      if (failure) {
        return;
      }

      failure = error;
      lines.close();
      child.stdin.destroy();
      child.kill("SIGTERM");
      escalation = setTimeout(() => {
        child.kill("SIGKILL");
        child.stdout.destroy();
        child.stderr.destroy();
      }, 1000);
    };

    const deadline = setTimeout(
      () => fail(new Error(`Codex app-server timed out after ${timeoutMs}ms`)),
      timeoutMs,
    );

    child.stdin.on("error", fail);
    child.once("error", fail);
    child.once("close", (status) => {
      clearTimeout(deadline);
      clearTimeout(escalation);

      if (failure) {
        reject(failure);
      } else if (completed && status === 0) {
        finish();
      } else {
        reject(new Error(stderr.trim() || `Codex app-server exited ${status ?? 1}`));
      }
    });
    lines.on("line", (line) => {
      if (failure || completed) {
        return;
      }

      let message: RpcMessage;

      try {
        message = Schema.decodeSync(RpcMessage)(line);
      } catch {
        fail(new Error("Codex app-server returned invalid JSON"));

        return;
      }

      if (message.id === 0) {
        if (message.error) {
          return fail(new Error(message.error.message || "Codex app-server initialization failed"));
        }

        send({ method: "initialized", params: {} });

        if (!Predicate.isFunction(edits)) {
          send({ method: "config/batchWrite", id: 1, params: { edits, filePath: configPath } });
        } else {
          send({ method: "config/read", id: 2, params: { includeLayers: true } });
        }
      }

      if (message.id === 2 && Predicate.isFunction(edits)) {
        if (message.error) {
          return fail(new Error(message.error.message || "Codex config read failed"));
        }

        let current: ReturnType<typeof userLayer>;

        try {
          current = userLayer(Schema.decodeUnknownSync(ConfigRead)(message.result), configPath);
        } catch {
          return fail(new Error("Codex app-server returned an unexpected configuration"));
        }

        send({
          method: "config/batchWrite",
          id: 1,
          params: {
            edits: edits(current.user),
            filePath: configPath,
            expectedVersion: current.version || undefined,
          },
        });
      }

      if (message.id === 1) {
        if (message.error) {
          return fail(new Error(message.error.message || "Codex config update failed"));
        }

        completed = true;
        child.stdin.end();
      }
    });
    send({
      method: "initialize",
      id: 0,
      params: {
        clientInfo: { name: "dotfiles_bootstrap", title: "Dotfiles Bootstrap", version: "1" },
      },
    });
  });
  chmodSync(configPath, 0o600);

  return configPath;
}

export type CodexDefaults = { configPath: string; restricted: ReadonlyArray<string> };

export type CodexProjectRoot = { root: string; gitFiles?: boolean };

export async function configureDefaults(
  projectRoots: ReadonlyArray<CodexProjectRoot> = [],
): Promise<CodexDefaults> {
  const home = process.env.HOME || "";
  const local = localEdits(join(home, ".config/dotfiles/codex.json"));
  const overridden = new Set(local.map((edit) => edit.keyPath));

  const configPath = await writeConfigEdits((user) => [
    ...managedEdits().filter((edit) => !overridden.has(edit.keyPath)),
    ...local,
    ...projectRoots.flatMap(({ root, gitFiles }) =>
      projectTrustEdits(root, discoverCheckouts(root, { gitFiles }), user.projects),
    ),
  ]);

  return { configPath, restricted: restrictCodexState(codexHomePath()) };
}
