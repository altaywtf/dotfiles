import { runHarness, reportSyncFailures, type Session, type SyncFailure } from "./harness.ts";

const targets = [
  { target: "claude", readers: ["claude"] },
  { target: "codex", readers: ["codex", "opencode"] },
] as const;

export function syncToolSkills({ runtime, available }: Session): number {
  const failures: Array<SyncFailure> = [];

  if (runtime.commandExists("recall")) {
    for (const { target, readers } of targets) {
      if (readers.some((reader) => available.includes(reader))) {
        runHarness(runtime, "recall", "recall", ["skill", target, "--install"], failures);
      }
    }
  }

  return failures.length > 0 ? reportSyncFailures(runtime, failures, "Skill") : 0;
}
