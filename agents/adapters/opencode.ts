import { errorMessage } from "../../lib/diagnostics.ts";
import { openCodeCommand, syncOpenCode } from "../opencode.ts";
import type { Adapter } from "./adapter.ts";

export const opencode: Adapter = {
  label: "OpenCode",
  available: (runtime) => openCodeCommand(runtime) !== undefined,
  syncRules({ runtime, profile, plugins, failures, mode }) {
    try {
      syncOpenCode(runtime, profile, plugins, mode);
    } catch (error) {
      failures.push({ summary: "OpenCode configuration", diagnostic: errorMessage(error) });
    }
  },
};
