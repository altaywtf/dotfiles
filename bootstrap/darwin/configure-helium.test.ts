import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Effect } from "effect";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "vite-plus/test";
import { CommandRunner } from "../../lib/command.ts";
import {
  configureDefaultBrowser,
  configureHelium,
  disabledFlags,
  extensionProxy,
  extensions,
  heliumBundleId,
} from "./configure-helium.ts";

function run(root: string, status = 1, skipRunning = false) {
  return Effect.runPromise(
    configureHelium(root, skipRunning).pipe(
      Effect.provideService(
        CommandRunner,
        CommandRunner.of({ run: () => Effect.succeed({ status, stdout: "", stderr: "" }) }),
      ),
      Effect.provide(nodeServices),
    ),
  );
}

function assertExtensions(root: string) {
  assert.deepEqual(Object.keys(extensions).sort(), [
    "aeblfdkhhhdcdjpifhhbdiojplfjncoa",
    "mfnicocicmmlkpjnaffgihfjhdgjkdjg",
  ]);

  for (const id of Object.keys(extensions)) {
    const path = join(root, "External Extensions", `${id}.json`);
    assert.deepEqual(JSON.parse(readFileSync(path, "utf8")), {
      external_update_url: extensionProxy,
    });
    assert.equal(statSync(path).mode & 0o777, 0o600);
  }
}

function profile(root: string, name: string, contents: string) {
  const directory = join(root, name);
  mkdirSync(directory, { recursive: true });
  const path = join(directory, "Preferences");
  writeFileSync(path, contents, { mode: 0o640 });

  return path;
}

test("every user profile gets vertical tabs while unrelated settings survive and reruns converge", async () => {
  const root = mkdtempSync(join(tmpdir(), "helium-profiles-"));

  try {
    writeFileSync(join(root, "BrowserMetrics-spare.pma"), "metrics");
    const state = join(root, "Local State");
    writeFileSync(
      state,
      '{"browser":{"enabled_labs_experiments":["helium-noise-canvas@1","other-flag@1"],"last":"x"},"keep":1}',
      { mode: 0o640 },
    );

    const first = profile(
      root,
      "Default",
      '{"helium":{"browser":{"layout":0,"vertical_right_aligned":true},"other":1},"keep":"dünya"}',
    );

    const second = profile(root, "Profile 2", "{}");
    const system = profile(root, "System Profile", "{}");
    const guest = profile(root, "Guest Profile", "{}");
    await run(root);

    assert.deepEqual(JSON.parse(readFileSync(first, "utf8")), {
      helium: { browser: { layout: 2, vertical_right_aligned: true }, other: 1 },
      keep: "dünya",
    });
    assert.equal(JSON.parse(readFileSync(second, "utf8")).helium.browser.layout, 2);
    assert.equal(readFileSync(system, "utf8"), "{}");
    assert.equal(readFileSync(guest, "utf8"), "{}");
    assert.equal(statSync(first).mode & 0o777, 0o640);
    assert.deepEqual(JSON.parse(readFileSync(state, "utf8")), {
      browser: { enabled_labs_experiments: ["other-flag@1", ...disabledFlags], last: "x" },
      keep: 1,
    });
    assert.equal(statSync(state).mode & 0o777, 0o640);
    assertExtensions(root);

    const files = [
      first,
      state,
      join(root, "External Extensions", `${Object.keys(extensions)[0]}.json`),
    ];

    const modified = files.map((path) => statSync(path).mtimeMs);
    await run(root);
    assert.deepEqual(
      files.map((path) => statSync(path).mtimeMs),
      modified,
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("a fresh installation seeds a private Default profile", async () => {
  const temporary = mkdtempSync(join(tmpdir(), "helium-new-"));

  try {
    const root = join(temporary, "Helium");
    await run(root);
    const path = join(root, "Default/Preferences");
    assert.equal(JSON.parse(readFileSync(path, "utf8")).helium.browser.layout, 2);
    assert.equal(statSync(path).mode & 0o777, 0o600);
    assert.deepEqual(JSON.parse(readFileSync(join(root, "Local State"), "utf8")), {
      browser: { enabled_labs_experiments: disabledFlags },
    });
    assertExtensions(root);
  } finally {
    rmSync(temporary, { recursive: true, force: true });
  }
});

test("a running browser, a failed process check and malformed files leave everything untouched", async () => {
  const root = mkdtempSync(join(tmpdir(), "helium-invalid-"));

  try {
    const path = profile(root, "Default", "{}");
    await assert.rejects(run(root, 0), /Quit Helium/);
    await run(root, 0, true);
    await assert.rejects(run(root, 2), /Could not check/);

    for (const contents of ["not json", '{"helium":[]}', '{"helium":{"browser":42}}']) {
      const invalid = profile(root, "Profile 2", contents);
      await assert.rejects(run(root));
      assert.equal(readFileSync(invalid, "utf8"), contents);
      assert.equal(readFileSync(path, "utf8"), "{}");
    }

    rmSync(join(root, "Profile 2"), { recursive: true });
    const state = join(root, "Local State");

    for (const contents of ["not json", '{"browser":{"enabled_labs_experiments":"x"}}']) {
      writeFileSync(state, contents);
      await assert.rejects(run(root));
      assert.equal(readFileSync(state, "utf8"), contents);
      assert.equal(readFileSync(path, "utf8"), "{}");
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

function defaultBrowserCalls(initial: ReadonlyArray<string>, linked: boolean) {
  const calls: Array<string> = [];

  const owners = new Map(
    [...initial.entries()].map(([index, id]) => [["http", "https"][index], id]),
  );

  return Effect.runPromise(
    configureDefaultBrowser().pipe(
      Effect.provideService(
        CommandRunner,
        CommandRunner.of({
          run: (command, args = []) => {
            calls.push([command, ...args].join(" "));

            if (args[0] === "-s") {
              for (const scheme of linked ? ["http", "https"] : [args[2]]) {
                owners.set(scheme, args[1] ?? "");
              }
            }

            const owner = args[0] === "-d" ? owners.get(args[1] ?? "") : undefined;

            return Effect.succeed({ status: 0, stdout: `${owner ?? ""}\n`, stderr: "" });
          },
        }),
      ),
    ),
  ).then(() => calls);
}

test("the default browser asks once when macOS links https to http", async () => {
  const chrome = "com.google.Chrome";

  assert.deepEqual(await defaultBrowserCalls([chrome, chrome], true), [
    "duti -d http",
    `duti -s ${heliumBundleId} http`,
    "duti -d https",
  ]);
  assert.deepEqual(await defaultBrowserCalls([chrome, chrome], false), [
    "duti -d http",
    `duti -s ${heliumBundleId} http`,
    "duti -d https",
    `duti -s ${heliumBundleId} https`,
  ]);
  assert.deepEqual(await defaultBrowserCalls([heliumBundleId, heliumBundleId], false), [
    "duti -d http",
    "duti -d https",
  ]);
});
