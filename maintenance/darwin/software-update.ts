import type { RawCommandResult } from "../command.ts";

export type SoftwareUpdates = {
  readonly items: ReadonlyArray<string>;
  readonly restart_required: boolean;
};

export function parseSoftwareUpdate(result: RawCommandResult): SoftwareUpdates {
  const output = `${result.stdout}\n${result.stderr}`;

  if (/Scan finished with error/i.test(output)) {
    throw new Error("softwareupdate could not finish its scan");
  }

  const items = [...output.matchAll(/^\s*\* Label: (.+)$/gm)].map(([, label]) => label.trim());

  if (items.length === 0 && !/No new software available/i.test(output)) {
    throw new Error("softwareupdate returned an unsupported listing");
  }

  return { items, restart_required: /Action: restart/i.test(output) };
}
