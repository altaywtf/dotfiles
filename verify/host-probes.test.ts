import assert from "node:assert/strict";
import { join } from "node:path";
import { test } from "vite-plus/test";
import { readProfileModel, requireProfile } from "../profiles/model.ts";
import { selections } from "../profiles/selection.ts";
import { hostProbes } from "./host-probes.ts";

const model = readProfileModel(join(import.meta.dirname, "../profiles/profiles.json"));

const sorted = (probes: ReturnType<typeof hostProbes>) => ({
  ...probes,
  commands: [...probes.commands].sort(),
  scripts: [...probes.scripts].sort(),
});

const probes = (profile: string, darwin: boolean) =>
  sorted(hostProbes(requireProfile(model, profile).capabilities, darwin));

const tailscale = "tailscale status --peers=false";
const personalTools = ["asc --version", "crabbox --version", "gitcrawl --version"];
const xcode = "bootstrap/darwin/xcode.ts";
const power = "bootstrap/darwin/configure-power.ts";
const browse = "bootstrap/darwin/install-browse.ts";
const desktop = "/Applications/OpenCode.app/Contents/Resources/opencode-cli --version";
const none = { commands: [], scripts: [], ghosttyConfig: false, remotePrompt: false };

const macSelections = selections.filter((profile) => profile !== "devbox managed");

test("macOS profiles require the tools their role installs", () => {
  const expected = {
    agent: { ...none, scripts: [xcode] },
    base: { ...none, scripts: [xcode] },
    "base personal": { ...none, scripts: [xcode] },
    devbox: {
      ...none,
      commands: ["opencode --version", tailscale, "xcodes version"],
      scripts: [xcode, power],
      remotePrompt: true,
    },
    "devbox personal": {
      ...none,
      commands: [...personalTools, "opencode --version", tailscale, "xcodes version"],
      scripts: [xcode, power],
      remotePrompt: true,
    },
    workstation: {
      ...none,
      commands: ["op --version", desktop],
      scripts: [browse, xcode],
      ghosttyConfig: true,
    },
    "workstation personal": {
      ...none,
      commands: [...personalTools, "op --version", desktop, tailscale],
      scripts: [browse, xcode],
      ghosttyConfig: true,
    },
  };

  assert.deepEqual(
    Object.fromEntries(macSelections.map((profile) => [profile, probes(profile, true)])),
    Object.fromEntries(Object.entries(expected).map(([name, value]) => [name, sorted(value)])),
  );
});

test("Linux profiles skip macOS-only tools", () => {
  const devbox = { ...none, commands: ["opencode --version", tailscale], remotePrompt: true };

  for (const [profile, expected] of [
    ["agent", none],
    ["base", none],
    ["base personal", none],
    ["devbox", devbox],
    ["devbox personal", devbox],
    ["devbox managed", { ...devbox, commands: ["opencode --version"] }],
  ] as const) {
    assert.deepEqual(probes(profile, false), sorted(expected), profile);
  }
});
