import assert from "node:assert/strict";
import { Effect, Schema } from "effect";
import { test } from "vite-plus/test";
import { profiles, requireProfile } from "./model.ts";
import {
  decide,
  roleArguments,
  selectRole,
  Selection,
  selections,
  templateData,
} from "./selection.ts";

test("selection round-trips through role arguments, markers, layers and template facts", () => {
  const layers = {
    agent: [],
    base: ["base"],
    "base personal": ["base", "personal"],
    devbox: ["base", "devbox"],
    "devbox managed": ["base", "devbox"],
    "devbox personal": ["base", "devbox", "personal"],
    workstation: ["base", "workstation"],
    "workstation personal": ["base", "workstation", "personal"],
  };

  assert.deepEqual([...selections].sort(), Object.keys(layers).sort());

  for (const selection of selections) {
    const [role, option] = roleArguments(selection);
    const personal = option === "--personal";
    const managed = option === "--managed";
    assert.equal(Effect.runSync(selectRole(role, { personal, managed }, false)), selection);

    const profile = requireProfile(selection);
    const workstation = role === "workstation";
    assert.equal(
      profile.installSteps.some((step) => step === "install-slopwake"),
      selection === "workstation",
    );

    const expected = {
      personal,
      devbox: role === "devbox",
      workstation,
      agent: role === "agent",
      managed,
      personalHost: ["devbox personal", "workstation personal"].includes(selection),
      tailscale: ["devbox", "devbox personal", "workstation personal"].includes(selection),
    };

    assert.deepEqual(templateData(selection).profile, expected, selection);
    assert.deepEqual(profile.capabilities, expected, selection);
    assert.equal(
      profile.installSteps.some((step) => step === "install-openmono"),
      process.platform === "darwin" && expected.personalHost,
      selection,
    );
    assert.deepEqual(profile.agentLayers, layers[selection], selection);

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
    "personal-devbox",
  ]) {
    assert.throws(() => requireProfile(name));
    assert.throws(() => Schema.decodeUnknownSync(Selection)(name));
  }
});

test("only the exact guarded command can resume a pending switch", () => {
  for (const [from, to] of [
    ["workstation", "base"],
    ["devbox", "devbox personal"],
    ["devbox personal", "workstation personal"],
  ] as const) {
    for (const state of [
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

test("a pending switch between agent and human profiles is inconsistent", () => {
  for (const pending of [
    { from: "agent", to: "base" },
    { from: "base", to: "agent" },
  ] as const) {
    assert.throws(
      () =>
        Effect.runSync(
          decide(
            { recorded: pending.from, pending },
            { requested: pending.to, guarded: true },
            "linux",
          ),
        ),
      /inconsistent/,
    );
  }
});
