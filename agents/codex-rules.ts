import { lstatSync, mkdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { isInside } from "../lib/paths.ts";
import { Schema } from "effect";
import { ownedRule, pluginRules } from "./plugin-rules.ts";

import { errorMessage, sanitizeDiagnostic } from "../lib/diagnostics.ts";
import { decodeOrThrow } from "./decode.ts";
import type { SyncFailure } from "./harness.ts";
import { writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";
import { writeFileAtomic } from "../lib/atomic-write.ts";

const LABEL = "Codex rules";

const CodexPluginList = Schema.Struct({
  installed: Schema.Array(
    Schema.Struct({
      name: Schema.String,
      marketplaceName: Schema.String,
      version: Schema.String,
      installed: Schema.Boolean,
    }),
  ),
});

type RulePlugin = { readonly name: string; readonly marketplaceId: string };

function currentContents(path: string): string | undefined {
  try {
    return lstatSync(path).isFile() ? readFileSync(path, "utf8") : undefined;
  } catch {
    return undefined;
  }
}

export function syncCodexRules(
  runtime: Runtime,
  plugins: ReadonlyArray<RulePlugin>,
  failures: Array<SyncFailure>,
  mode: "sync" | "adopt" = "sync",
): void {
  if (!runtime.commandExists("codex")) {
    return;
  }

  const home = runtime.env.HOME;

  if (home === undefined) {
    failures.push({ summary: `${LABEL}: HOME is not set`, diagnostic: "" });

    return;
  }

  const codexHome = resolve(runtime.env.CODEX_HOME || join(home, ".codex"));
  const target = join(codexHome, "AGENTS.md");

  if (mode === "adopt" && currentContents(target) === undefined) {
    return;
  }

  try {
    const installed: Array<(typeof CodexPluginList.Type.installed)[number]> = [];

    for (const marketplace of new Set(plugins.map((plugin) => plugin.marketplaceId))) {
      const listArgs = ["plugin", "list", "--marketplace", marketplace, "--json"];
      const listed = runtime.run("codex", listArgs, { stdout: "capture", stderr: "capture" });

      if (listed.status !== 0) {
        failures.push({
          diagnostic: sanitizeDiagnostic(`${listed.stdout}\n${listed.stderr}`),
          summary: `${LABEL}: codex ${listArgs.join(" ")} (exit ${listed.status})`,
        });

        return;
      }

      const list = decodeOrThrow(
        Schema.fromJsonString(CodexPluginList),
        listed.stdout,
        (detail) => `unexpected plugin list for ${marketplace}: ${detail}`,
      );

      installed.push(
        ...list.installed.filter(
          (plugin) => plugin.installed && plugin.marketplaceName === marketplace,
        ),
      );
    }

    const cacheRoot = join(codexHome, "plugins/cache");

    const entries = plugins.map((plugin) => ({
      plugin,
      entry: installed.find(
        (candidate) =>
          candidate.name === plugin.name && candidate.marketplaceName === plugin.marketplaceId,
      ),
    }));

    const missing = entries.filter(({ entry }) => entry === undefined);

    if (missing.length > 0) {
      writeLine(
        runtime.stdout,
        `${LABEL}: kept ${target}; not installed in Codex: ${missing
          .map(({ plugin }) => `${plugin.name}@${plugin.marketplaceId}`)
          .join(", ")}`,
      );

      return;
    }

    const fragments = entries.flatMap(({ entry }) => {
      if (entry === undefined) {
        return [];
      }

      const rulesDir = join(cacheRoot, entry.marketplaceName, entry.name, entry.version, "rules");

      if (
        [entry.marketplaceName, entry.name, entry.version].some(
          (part) => part === "" || part === "." || part === ".." || /[\\/]/.test(part),
        ) ||
        !isInside(cacheRoot, rulesDir)
      ) {
        throw new Error(`plugin cache path escapes ${cacheRoot}: ${rulesDir}`);
      }

      return pluginRules(rulesDir).map(({ body }) => body);
    });

    const rule = ownedRule(runtime, target);
    const info = lstatSync(target, { throwIfNoEntry: false });
    const current = currentContents(target);

    if (mode === "adopt") {
      if (fragments.length && current === `${fragments.join("\n\n")}\n`) {
        rule.remember(current);
      }

      return;
    }

    if (fragments.length === 0) {
      if (info && rule.canChange(current)) {
        rule.remove();
        writeLine(runtime.stdout, `${LABEL}: removed ${target}; no Codex plugin ships rules`);
      }

      return;
    }

    const contents = `${fragments.join("\n\n")}\n`;

    if (info && current !== contents && !rule.canChange(current)) {
      return;
    }

    if (current === contents && info !== undefined && (info.mode & 0o777) === 0o600) {
      rule.remember(contents);

      return;
    }

    mkdirSync(codexHome, { recursive: true, mode: 0o700 });
    writeFileAtomic(target, contents);
    rule.remember(contents);
    writeLine(runtime.stdout, `${LABEL}: wrote ${target}`);
  } catch (error) {
    failures.push({ summary: LABEL, diagnostic: errorMessage(error) });
  }
}
