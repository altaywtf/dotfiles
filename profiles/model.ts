import { Record as Records, Schema } from "effect";
import { facts, Selection, selections } from "./selection.ts";

export type InstallStep =
  | "apply-dotfiles"
  | "install-runtimes"
  | "install-repository-dependencies"
  | "configure-codex"
  | "install-browse"
  | "install-slopwake"
  | "install-openmono"
  | "sync-agents";

type ExternalPackage = { readonly packageType: "brew" | "cask"; readonly name: string };

type Role = {
  readonly installSteps: ReadonlyArray<InstallStep>;
  readonly brewfiles: ReadonlyArray<string>;
  readonly personalBrewfiles?: ReadonlyArray<string>;
  readonly externalHomebrew?: ReadonlyArray<ExternalPackage>;
};

const setup = [
  "apply-dotfiles",
  "install-runtimes",
  "install-repository-dependencies",
  "configure-codex",
] as const;

const base = {
  installSteps: [...setup, "sync-agents"],
  brewfiles: ["homebrew/Brewfile"],
} as const satisfies Role;

const roles = {
  base,
  devbox: {
    installSteps: base.installSteps,
    brewfiles: [...base.brewfiles, "homebrew/Brewfile.desktop", "homebrew/Brewfile.devbox"],
    personalBrewfiles: ["homebrew/Brewfile.personal"],
  },
  workstation: {
    installSteps: [...setup, "install-browse", "sync-agents"],
    brewfiles: [...base.brewfiles, "homebrew/Brewfile.desktop", "homebrew/Brewfile.workstation"],
    personalBrewfiles: ["homebrew/Brewfile.personal", "homebrew/Brewfile.personal-workstation"],
  },
} as const satisfies Record<string, Role>;

export type AgentLayer = keyof typeof roles | "personal";

export type ProfileConfig = Omit<Role, "installSteps" | "personalBrewfiles"> & {
  readonly capabilities: ReturnType<typeof facts>;
  readonly agentLayers: ReadonlyArray<AgentLayer>;
  readonly installSteps: ReadonlyArray<InstallStep> | readonly ["agent-runtime"];
};

function compose(name: Selection): ProfileConfig {
  const capabilities = facts(name);
  const { agent, devbox, personal, workstation } = capabilities;

  if (agent) {
    return { capabilities, brewfiles: [], agentLayers: [], installSteps: ["agent-runtime"] };
  }

  const role = workstation ? "workstation" : devbox ? "devbox" : "base";
  const { personalBrewfiles = [], ...config }: Role = roles[role];
  const agentLayers: Array<AgentLayer> = role === "base" ? [role] : ["base", role];

  if (personal) {
    agentLayers.push("personal");
  }

  return {
    ...config,
    installSteps:
      process.platform === "darwin" && capabilities.personalHost
        ? ["install-openmono", ...config.installSteps]
        : name === "workstation"
          ? ["install-slopwake", ...config.installSteps]
          : config.installSteps,
    capabilities,
    brewfiles: [...config.brewfiles, ...(personal ? personalBrewfiles : [])],
    agentLayers,
  };
}

export const profiles = Records.fromIterableWith(selections, (name) => [name, compose(name)]);

export function requireProfile(name: string): ProfileConfig {
  if (!Schema.is(Selection)(name)) {
    throw new Error(`unknown profile ${name || "<empty>"}`);
  }

  return profiles[name];
}
