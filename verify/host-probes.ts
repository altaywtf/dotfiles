import { openCodeDesktopCli } from "../agents/opencode.ts";
import type { ProfileConfig } from "../profiles/model.ts";

type HostProbes = {
  readonly commands: ReadonlyArray<string>;
  readonly scripts: ReadonlyArray<string>;
  readonly ghosttyConfig: boolean;
  readonly remotePrompt: boolean;
};

export function hostProbes(
  { devbox, personal, tailscale, workstation }: ProfileConfig["capabilities"],
  darwin: boolean,
): HostProbes {
  const personalHost = personal && (devbox || workstation);

  return {
    commands: [
      ...(darwin && personalHost ? ["asc --version"] : []),
      ...(personalHost && (darwin || process.arch === "x64")
        ? ["crabbox --version", "putemu --version", "putio version"]
        : []),
      ...(devbox ? ["opencode --version"] : []),
      ...(workstation ? ["op --version", `${openCodeDesktopCli} --version`] : []),
      ...(tailscale ? ["tailscale status --peers=false"] : []),
      ...(darwin && devbox ? ["xcodes version"] : []),
    ],
    scripts: [
      ...(darwin && personalHost ? ["bootstrap/darwin/install-openmono.ts"] : []),
      ...(workstation ? ["bootstrap/darwin/install-browse.ts"] : []),
      ...(workstation && !personal ? ["bootstrap/darwin/install-slopwake.ts"] : []),
      ...(darwin ? ["bootstrap/darwin/xcode.ts"] : []),
      ...(darwin && devbox ? ["bootstrap/darwin/configure-power.ts"] : []),
    ],
    ghosttyConfig: darwin && (workstation || devbox),
    remotePrompt: devbox,
  };
}
