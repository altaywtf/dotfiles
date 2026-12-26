import { Effect } from "effect";
import { resolve } from "node:path";
import { runChecked, runCommand } from "../../lib/command.ts";
import { fail } from "../../lib/program.ts";

const repoRoot = resolve(import.meta.dirname, "../..");

type Baseline = "desktop" | "desktop,personal-desktop" | "spotlight";

const defaults = (baseline: Baseline) => [
  "-C",
  repoRoot,
  "-E",
  baseline,
  "bootstrap",
  "macos",
  "defaults",
];

export const checkMacosDefaults = Effect.fn("checkMacosDefaults")(function* (baseline: Baseline) {
  const command = [...defaults(baseline), "status", "--missing"];
  const result = yield* runCommand("mise", command);

  if (result.status !== 0) {
    return yield* fail(
      `${baseline} settings check failed; inspect with: mise ${command.join(" ")}`,
    );
  }

  if (result.stdout.trim() === "") {
    return yield* fail(`mise loaded no settings for ${baseline}`);
  }
});

export const applyMacosDefaults = Effect.fn("applyMacosDefaults")(function* (baseline: Baseline) {
  yield* runChecked("mise", [...defaults(baseline), "apply", "--yes"], { output: "inherit" });
});
