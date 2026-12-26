import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { Effect, Schema } from "effect";
import { test } from "vite-plus/test";
import { parseProfileModel, requireProfile } from "./model.ts";
import {
  decide,
  facts,
  roleArguments,
  selectRole,
  Selection,
  selections,
  templateData,
} from "./selection.ts";

const source = readFileSync(join(import.meta.dirname, "profiles.json"), "utf8");
const model = parseProfileModel(source);

test("selection round-trips through role arguments, markers, layers and template facts", () => {
  assert.deepEqual([...selections].sort(), [
    "agent",
    "base",
    "base personal",
    "devbox",
    "devbox managed",
    "devbox personal",
    "workstation",
    "workstation personal",
  ]);

  for (const selection of selections) {
    const [role, option] = roleArguments(selection);

    const decoded = Effect.runSync(
      selectRole(
        role,
        { personal: option === "--personal", managed: option === "--managed" },
        false,
      ),
    );

    assert.equal(decoded, selection);
    assert.equal(Schema.encodeSync(Selection)(selection), selection);
    const profile = requireProfile(model, selection);
    const { personal, devbox, workstation, tailscale } = profile.capabilities;
    const managed = option === "--managed";
    assert.deepEqual(templateData(selection).profile, {
      personal,
      devbox,
      workstation,
      agent: role === "agent",
      managed,
      personalHost: personal && (workstation || devbox),
      tailscale,
    });

    const layers =
      role === "agent"
        ? []
        : ["base", ...(role === "base" ? [] : [role]), ...(personal ? ["personal"] : [])];

    assert.deepEqual(profile.agentLayers, layers);

    for (const platform of ["darwin", "linux"] as const) {
      const resolve = () =>
        Effect.runSync(decide({ recorded: selection, pending: undefined }, {}, platform));

      if (
        ((role === "agent" || managed) && platform === "darwin") ||
        (workstation && platform === "linux")
      ) {
        assert.throws(resolve, /requires/);
      } else {
        assert.equal(resolve().target, selection);
      }
    }
  }

  assert.equal(facts("base personal").personalHost, false);
  assert.deepEqual(
    { ...model.profiles["devbox managed"], capabilities: undefined },
    { ...model.profiles.devbox, capabilities: undefined },
  );
  assert.deepEqual(model.profiles["base personal"].brewfiles, ["homebrew/Brewfile"]);
  assert.deepEqual(model.profiles["base personal"].installSteps, model.profiles.base.installSteps);
  assert.deepEqual(model.profiles.workstation.installSteps.slice(-2), [
    "install-browse",
    "sync-agents",
  ]);
  assert.deepEqual(model.profiles.agent.installSteps, ["agent-runtime"]);
  assert.deepEqual(model.profiles.agent.brewfiles, []);
});

test("reject malformed and unsupported declarations in any role", () => {
  for (const input of [
    "{",
    "{}",
    source.replace('"base":', '"extra":{}, "base":'),
    source.replace('"agent-runtime"', '"sync-agents"'),
    source.replace('"install-runtimes"', '"configure-codex"'),
    source.replace('"sync-agents"', '"unknown"'),
    source.replace('"sync-agents"', '"configure-codex"'),
    source.replace('"homebrew/Brewfile.devbox"', '"homebrew/Brewfile"'),
    source.replace('"workstation": {', '"workstation": {"externalHomebrew":[{}],'),
    source.replace('"agent": {', '"agent": {"agentLayers":["base"],'),
  ]) {
    assert.throws(() => parseProfileModel(input));
  }

  for (const name of [
    "constructor",
    "__proto__",
    "agent personal",
    "base managed",
    "devbox managed personal",
    "base  personal",
    " base",
    "devbox\n",
    "developer",
    "personal-devbox",
    "personal-workstation",
  ]) {
    assert.throws(() => requireProfile(model, name));
    assert.throws(() => Schema.decodeUnknownSync(Selection)(name));
  }
});

test("only the exact guarded command can start or resume a migration", () => {
  for (const [from, to] of [
    ["developer", "base"],
    ["personal-devbox", "devbox personal"],
    ["personal-workstation", "workstation personal"],
  ] as const) {
    for (const state of [
      { recorded: from, pending: undefined },
      { recorded: from, pending: { from, to } },
      { recorded: to, pending: { from, to } },
    ]) {
      for (const requested of [undefined, ...selections]) {
        for (const guarded of [true, false]) {
          const run = () => Effect.runSync(decide(state, { requested, guarded }, "darwin"));

          if (requested === to && guarded) {
            assert.deepEqual(run(), { target: to, change: { from, to } });
          } else {
            assert.throws(run, /--switch-profile/);
          }
        }
      }
    }
  }

  for (const recorded of selections) {
    for (const requested of selections) {
      const run = () =>
        Effect.runSync(
          decide(
            { recorded, pending: undefined },
            { requested, guarded: true },
            requested === "agent" || requested === "devbox managed" ? "linux" : "darwin",
          ),
        );

      if ((recorded === "agent") !== (requested === "agent")) {
        assert.throws(run, /separate account/);
      } else {
        assert.equal(run().target, requested);
      }
    }
  }
});
