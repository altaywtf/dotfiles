import { Effect, FileSystem, Schema } from "effect";
import { readFileSync } from "node:fs";
import { facts, selections, type Selection } from "./selection.ts";

const HumanSteps = Schema.TupleWithRest(
  Schema.Tuple([
    Schema.Literal("apply-dotfiles"),
    Schema.Literal("install-runtimes"),
    Schema.Literal("install-repository-dependencies"),
  ]),
  [
    Schema.Literals([
      "install-oh-my-zsh",
      "trust-agent-worktrees",
      "install-gh-extensions",
      "configure-codex",
      "sync-agents",
    ]),
  ],
);

const DesktopSteps = Schema.Tuple([
  Schema.Literal("install-workstation-apps"),
  Schema.Literal("configure-default-apps"),
]);

const externalHomebrew = Schema.optionalKey(
  Schema.Array(
    Schema.Struct({
      packageType: Schema.Literals(["brew", "cask"]),
      name: Schema.NonEmptyString,
    }),
  ),
);

const host = {
  brewfiles: Schema.NonEmptyArray(Schema.NonEmptyString),
  personalBrewfiles: Schema.NonEmptyArray(Schema.NonEmptyString),
  externalHomebrew,
};

const Document = Schema.fromJsonString(
  Schema.Struct({
    base: Schema.Struct({
      brewfiles: Schema.Tuple([Schema.Literal("homebrew/Brewfile")]),
      installSteps: HumanSteps,
      externalHomebrew,
    }),
    workstation: Schema.Struct({ ...host, installSteps: DesktopSteps }),
    devbox: Schema.Struct(host),
    agent: Schema.Struct({ installSteps: Schema.Tuple([Schema.Literal("agent-runtime")]) }),
  }),
);

export type InstallStep = (typeof HumanSteps.Type)[number] | (typeof DesktopSteps.Type)[number];

export type AgentLayer = Exclude<Selection, "agent" | `${string} personal`> | "personal";

export type ProfileConfig = {
  readonly capabilities: Pick<ReturnType<typeof facts>, "personal" | "devbox" | "workstation">;
  readonly brewfiles: ReadonlyArray<string>;
  readonly agentLayers: ReadonlyArray<AgentLayer>;
  readonly installSteps: ReadonlyArray<InstallStep> | readonly ["agent-runtime"];
  readonly externalHomebrew?: typeof externalHomebrew.Type;
};

export type ProfileModel = { readonly profiles: Readonly<Record<string, ProfileConfig>> };

class ProfileModelError extends Schema.TaggedError<
  ProfileModelError,
  { readonly brand: unique symbol }
>()("ProfileModelError", {
  message: Schema.String,
  cause: Schema.optionalKey(Schema.Defect()),
}) {}

function compose(model: typeof Document.Type, name: Selection): ProfileConfig {
  const { personal, workstation, devbox, agent } = facts(name);
  const capabilities = { personal, workstation, devbox };

  if (agent) {
    return { capabilities, brewfiles: [], agentLayers: [], installSteps: model.agent.installSteps };
  }

  const role = workstation ? "workstation" : devbox ? "devbox" : undefined;
  const addition = role && model[role];
  const agentLayers: Array<AgentLayer> = ["base"];

  if (role) {
    agentLayers.push(role);
  }

  if (personal) {
    agentLayers.push("personal");
  }

  return {
    capabilities,
    agentLayers,
    brewfiles: [
      ...model.base.brewfiles,
      ...(addition?.brewfiles ?? []),
      ...(personal ? (addition?.personalBrewfiles ?? []) : []),
    ],
    externalHomebrew: [
      ...(model.base.externalHomebrew ?? []),
      ...(addition?.externalHomebrew ?? []),
    ],
    installSteps: [
      ...model.base.installSteps,
      ...(workstation ? model.workstation.installSteps : []),
    ],
  };
}

const parseProfileModelEffect = Effect.fn("parseProfileModel")(function* (contents: string) {
  const model = yield* Schema.decodeEffect(Document, { errors: "all", onExcessProperty: "error" })(
    contents,
  ).pipe(
    Effect.mapError(
      (cause) =>
        new ProfileModelError({
          message: `profile model has an invalid shape: ${cause.message}`,
          cause,
        }),
    ),
  );

  const profiles: Record<string, ProfileConfig> = {};

  for (const name of selections) {
    const profile = compose(model, name);

    for (const field of ["brewfiles", "installSteps"] as const) {
      const values = profile[field];

      if (new Set<string>(values).size !== values.length) {
        return yield* new ProfileModelError({
          message: `profile ${name} ${field} must contain unique values`,
        });
      }
    }

    profiles[name] = profile;
  }

  return { profiles };
});

export const readProfileModelEffect = Effect.fn("readProfileModel")(function* (path: string) {
  const fs = yield* FileSystem.FileSystem;

  const contents = yield* fs.readFileString(path).pipe(
    Effect.mapError(
      (cause) =>
        new ProfileModelError({
          message: `cannot read profile model ${path}: ${cause.message}`,
          cause,
        }),
    ),
  );

  return yield* parseProfileModelEffect(contents);
});

export function parseProfileModel(contents: string): ProfileModel {
  return Effect.runSync(parseProfileModelEffect(contents));
}

export function readProfileModel(path: string): ProfileModel {
  return parseProfileModel(readFileSync(path, "utf8"));
}

export function requireProfile(model: ProfileModel, name: string): ProfileConfig {
  if (!Object.hasOwn(model.profiles, name)) {
    throw new Error(`unknown profile ${name || "<empty>"}`);
  }

  return model.profiles[name];
}
