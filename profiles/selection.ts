import { Effect, Schema } from "effect";
import { CliFailure } from "../lib/program.ts";

const humanRoles = ["base", "devbox", "workstation"] as const;
const Role = Schema.Literals([...humanRoles, "agent"]);

export const Selection = Schema.Literals([
  "agent",
  ...humanRoles.flatMap((role) => [role, `${role} personal`] as const),
  "devbox managed",
]);

export type Selection = typeof Selection.Type;

export const selections = Selection.literals;

export function facts(selection: Selection) {
  const personal = selection.endsWith(" personal");
  const managed = selection === "devbox managed";
  const devbox = managed || selection === "devbox" || selection === "devbox personal";
  const workstation = selection === "workstation" || selection === "workstation personal";
  const personalHost = personal && (devbox || workstation);

  return {
    personal,
    devbox,
    workstation,
    managed,
    personalHost,
    tailscale: personalHost || (devbox && !managed),
    agent: selection === "agent",
  };
}

export function templateData(input: string) {
  return { profile: facts(Schema.decodeUnknownSync(Selection)(input)) };
}

export function roleArguments(selection: Selection) {
  return selection.replace(" ", " --").split(" ");
}

export function refusal(message: string, exitCode = 2, cause?: unknown) {
  return new CliFailure({ message, exitCode, cause });
}

export const normalizeProfile = (value: string) =>
  Schema.decodeUnknownEffect(Selection)(value).pipe(
    Effect.mapError((cause) => refusal(`unsupported profile: ${value}`, 2, cause)),
  );

export const selectRole = Effect.fn("selectRole")(function* (
  role: string | undefined,
  { personal, managed }: { readonly personal: boolean; readonly managed: boolean },
  guarded: boolean,
) {
  if (role === undefined && !personal && !managed && !guarded) {
    return undefined;
  }

  if (!Schema.is(Role)(role)) {
    return yield* refusal("expected one role: base, devbox, workstation or agent");
  }

  if (managed && (role !== "devbox" || personal)) {
    return yield* refusal("--managed works only with devbox, without --personal");
  }

  return yield* normalizeProfile(managed ? "devbox managed" : personal ? `${role} personal` : role);
});

const Retired = Schema.Literals(["developer", "personal-devbox", "personal-workstation"]);
export const Recorded = Schema.Union([Retired, Selection]);

const replacements = {
  developer: "base",
  "personal-devbox": "devbox personal",
  "personal-workstation": "workstation personal",
} as const satisfies Record<typeof Retired.Type, Selection>;

export const Pending = Schema.Struct({ from: Recorded, to: Selection });

export type Pending = typeof Pending.Type;

export type State = {
  readonly recorded: typeof Recorded.Type | undefined;
  readonly pending: Pending | undefined;
};

export type Request = {
  readonly requested?: string;
  readonly guarded?: boolean;
  readonly maintenance?: boolean;
  readonly source?: string;
};

export const equivalent = (name: typeof Recorded.Type) =>
  Schema.is(Retired)(name) ? replacements[name] : name;

const recovery = (name: Selection) =>
  `./dotfiles apply ${roleArguments(name).join(" ")} --switch-profile`;

function validChange({ from, to }: Pending) {
  return (
    from !== to &&
    from !== "agent" &&
    to !== "agent" &&
    (!Schema.is(Retired)(from) || equivalent(from) === to)
  );
}

export const validateState = Effect.fn("validateProfileState")(function* ({
  recorded,
  pending,
}: State) {
  if (
    pending &&
    (!validChange(pending) || (recorded !== pending.from && recorded !== pending.to))
  ) {
    return yield* refusal(
      "inconsistent profile and profile.pending; inspect both files before retrying",
      3,
    );
  }
});

export const readyProfile = Effect.fn("readyProfile")(function* (state: State) {
  yield* validateState(state);
  const { recorded, pending } = state;

  if (pending) {
    return yield* refusal(`profile switch pending; resume with ${recovery(pending.to)}`, 3);
  }

  if (Schema.is(Retired)(recorded)) {
    return yield* refusal(`retired profile ${recorded}; run ${recovery(equivalent(recorded))}`, 3);
  }

  return recorded;
});

export const validatePlatform = Effect.fn("validatePlatform")(function* (
  selection: Selection,
  platform: NodeJS.Platform = process.platform,
) {
  if (selection === "agent" && platform !== "linux") {
    return yield* refusal("agent requires Linux and a dedicated account");
  }

  if (facts(selection).managed && platform !== "linux") {
    return yield* refusal("devbox --managed requires Linux");
  }

  if (facts(selection).workstation && platform !== "darwin") {
    return yield* refusal("workstation requires macOS");
  }

  return selection;
});

export const decide = Effect.fn("decideProfile")(function* (
  state: State,
  request: Request,
  platform: NodeJS.Platform = process.platform,
) {
  yield* validateState(state);
  const { recorded, pending } = state;
  const { guarded, requested, maintenance, source } = request;

  if (pending && (!guarded || requested !== pending.to || maintenance || source !== undefined)) {
    return yield* refusal(`profile switch pending; resume with ${recovery(pending.to)}`, 3);
  }

  if (
    Schema.is(Retired)(recorded) &&
    (!guarded || requested !== equivalent(recorded) || maintenance)
  ) {
    return yield* refusal(`retired profile ${recorded}; run ${recovery(equivalent(recorded))}`, 3);
  }

  if (guarded && (requested === undefined || maintenance || source !== undefined)) {
    return yield* refusal(
      "--switch-profile requires a complete apply target without --agent-source",
    );
  }

  if (maintenance && !recorded) {
    return yield* refusal("maintenance requires an installed profile");
  }

  const target = yield* normalizeProfile(requested ?? recorded ?? "base");

  if (recorded && (recorded === "agent") !== (target === "agent")) {
    return yield* refusal(
      "agent requires a separate account; cannot switch between agent and human profiles",
    );
  }

  if (target === "agent" && source !== undefined) {
    return yield* refusal("agent does not install personal sources");
  }

  yield* validatePlatform(target, platform);

  const change =
    pending ?? (recorded && recorded !== target ? { from: recorded, to: target } : undefined);

  if (change && !guarded) {
    return yield* refusal(
      `this user is recorded as ${recorded}; run ${recovery(target)} to change it`,
    );
  }

  return { target, change };
});
