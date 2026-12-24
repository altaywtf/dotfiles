import type { Harness, PluginHarness } from "../harness.ts";
import type { Adapter, CliAdapter } from "./adapter.ts";
import { claude } from "./claude.ts";
import { codex } from "./codex.ts";
import { opencode } from "./opencode.ts";

export const ADAPTERS: Record<Harness, CliAdapter> & Record<PluginHarness, Adapter> = {
  claude,
  codex,
  opencode,
};
