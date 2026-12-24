import assert from "node:assert/strict";
import { test } from "vite-plus/test";
import { parseSoftwareUpdate } from "./software-update.ts";

const output = (stdout: string, stderr = "") => ({ status: 0, stdout, stderr });

const listing = [
  "Software Update Tool",
  "",
  "Finding available software",
  "Software Update found the following new or updated software:",
  "* Label: macOS 27.3.1-26C91",
  "\tTitle: macOS 27.3.1, Version: 27.3.1, Size: 3023594KiB, Recommended: YES, Action: restart, ",
].join("\n");

test("lists pending macOS updates and whether they restart", () => {
  assert.deepEqual(parseSoftwareUpdate(output(listing)), {
    items: ["macOS 27.3.1-26C91"],
    restart_required: true,
  });
  assert.deepEqual(parseSoftwareUpdate(output(listing.replace("Action: restart, ", ""))), {
    items: ["macOS 27.3.1-26C91"],
    restart_required: false,
  });
});

test("reads the empty result from either stream", () => {
  const none = { items: [], restart_required: false };
  assert.deepEqual(parseSoftwareUpdate(output("", "No new software available.\n")), none);
  assert.deepEqual(parseSoftwareUpdate(output("No new software available.\n")), none);
});

test("refuses a failed scan or an unknown listing instead of reporting no updates", () => {
  assert.throws(
    () =>
      parseSoftwareUpdate(output("No new software available.\n", "Scan finished with error: x")),
    /could not finish its scan/,
  );
  assert.throws(
    () => parseSoftwareUpdate(output("Software Update Tool\nFinding available software\n")),
    /unsupported listing/,
  );
});
