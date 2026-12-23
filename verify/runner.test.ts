import assert from "node:assert/strict";
import { layer as nodeServices } from "@effect/platform-node/NodeServices";
import { Effect, Layer } from "effect";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { test, vi } from "vite-plus/test";
import { CommandRunner } from "../lib/command.ts";
import { processAlive } from "../lib/lock.ts";
import { readPid } from "./pid-fixture.ts";
import { runChecks } from "./run.ts";

test("verification reports completed checks before a stalled child and cleans it up", async () => {
  const root = mkdtempSync(join(tmpdir(), "dotfiles-runner-"));
  const pidFile = join(root, "pid");
  const output: Array<string> = [];
  let failedBeforeTermination = false;

  const errorWrite = vi
    .spyOn(process.stderr, "write")
    .mockImplementation((chunk: string | Uint8Array) => {
      const text = String(chunk);
      output.push(text);

      if (text.includes("FAILED: quick")) {
        const pid = readPid(pidFile);
        failedBeforeTermination = pid !== undefined && processAlive(pid);
      }

      return true;
    });

  try {
    const started = Date.now();

    const result = await Effect.runPromise(
      runChecks(
        [
          {
            id: "quick",
            domain: "static",
            command: [
              process.execPath,
              "-e",
              `
        const fs = require('node:fs');
        setInterval(() => { if (fs.statSync(${JSON.stringify(pidFile)}, { throwIfNoEntry: false })?.size) process.exit(7); }, 20);
        setTimeout(() => process.exit(8), 9000);
      `,
            ],
            output: "failure",
          },
          {
            id: "success",
            domain: "static",
            command: [process.execPath, "-e", ""],
            output: "success",
          },
          {
            id: "stalled",
            domain: "static",
            command: [
              process.execPath,
              "-e",
              `require('node:fs').writeFileSync(${JSON.stringify(pidFile)}, String(process.pid)); process.stdout.write('progress before stall\\n'); process.stderr.write('warning before stall\\n'); setTimeout(() => process.exit(8), 9000)`,
            ],
            output: "timeout",
          },
        ],
        1500,
        3,
      ).pipe(Effect.provide(Layer.provideMerge(CommandRunner.layer, nodeServices))),
    );

    assert.equal(result, false);
    assert.equal(failedBeforeTermination, true);
    assert.ok(
      output.join("").indexOf("FAILED: quick") < output.join("").indexOf("FAILED: stalled"),
    );
    assert.match(output.join(""), /progress before stall\n/);
    assert.match(output.join(""), /warning before stall\n/);
    assert.match(output.join(""), /timed out after 1500ms/);
    assert.ok(Date.now() - started < 7000);
    const pid = readPid(pidFile);
    assert.ok(pid !== undefined);
    assert.throws(() => process.kill(pid, 0), { code: "ESRCH" });
  } finally {
    errorWrite.mockRestore();
    rmSync(root, { recursive: true, force: true });
  }
});

test("verification bounds active checks and drains queued checks after failure", async () => {
  let active = 0;
  let peak = 0;
  const completed: Array<string> = [];

  const runner = CommandRunner.of({
    run: (command) =>
      Effect.gen(function* () {
        active += 1;
        peak = Math.max(peak, active);
        yield* Effect.yieldNow;
        active -= 1;
        completed.push(command);

        return { status: command === "first" ? 7 : 0, stdout: "", stderr: "" };
      }),
  });

  const checks = ["first", "second", "third", "fourth"].map((id) => ({
    id,
    domain: "static",
    command: [id] satisfies [string],
    output: id,
  }));

  const result = await Effect.runPromise(
    runChecks(checks, 300_000, 2).pipe(Effect.provideService(CommandRunner, runner)),
  );

  assert.equal(result, false);
  assert.equal(peak, 2);
  assert.equal(active, 0);
  assert.deepEqual(completed.sort(), ["first", "fourth", "second", "third"]);
});

test("every test file runs in a registered check", () => {
  const repoRoot = resolve(import.meta.dirname, "..");
  const registry = readFileSync(join(repoRoot, "verify/checks.json"), "utf8");

  const files = spawnSync("git", ["ls-files", "*.test.ts"], { cwd: repoRoot, encoding: "utf8" })
    .stdout.split("\n")
    .filter((file) => file.length > 0);

  assert.ok(files.length > 0);
  assert.deepEqual(
    files.filter((file) => !registry.includes(`"${file}"`)),
    [],
  );
});
