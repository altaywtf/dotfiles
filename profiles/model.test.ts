import assert from "node:assert/strict";
import { Effect, Schema } from "effect";
import { test } from "vite-plus/test";
import { profiles, requireProfile } from "./model.ts";
import {
  decide,
  facts,
  roleArguments,
  selectRole,
  Selection,
  selections,
  templateData,
} from "./selection.ts";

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
    const profile = requireProfile(selection);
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
    { ...profiles["devbox managed"], capabilities: undefined },
    { ...profiles.devbox, capabilities: undefined },
  );
  assert.deepEqual(profiles["base personal"].brewfiles, ["homebrew/Brewfile"]);
  assert.deepEqual(profiles["base personal"].installSteps, profiles.base.installSteps);
  assert.deepEqual(profiles.workstation.installSteps.slice(-2), ["install-browse", "sync-agents"]);
  assert.deepEqual(profiles.agent.installSteps, ["agent-runtime"]);
  assert.deepEqual(profiles.agent.brewfiles, []);
});

test("reject unknown selections", () => {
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
    assert.throws(() => requireProfile(name));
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
