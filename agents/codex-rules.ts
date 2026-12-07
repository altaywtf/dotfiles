import { existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";
import { isInside } from "../lib/paths.ts";
import { Schema } from "effect";
import parseFrontmatter from "front-matter";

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

function ruleBody(path: string, contents: string): string {
  const text = contents.replaceAll(/\r\n?/g, "\n").trim();

  if (text !== "---" && !text.startsWith("---\n")) {
    return text;
  }

  if (!parseFrontmatter.test(text)) {
    throw new Error(`${path} has unterminated frontmatter`);
  }

  return parseFrontmatter(text).body.trim();
}

function pluginRules(rulesDir: string): Array<string> {
  if (!existsSync(rulesDir)) {
    return [];
  }

  return readdirSync(rulesDir, { withFileTypes: true })
    .filter((entry) => entry.isFile() && entry.name.endsWith(".md"))
    .map((entry) => entry.name)
    .sort()
    .map((name) => ruleBody(join(rulesDir, name), readFileSync(join(rulesDir, name), "utf8")))
    .filter((body) => body.length > 0);
}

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

  try {
    const listArgs = ["plugin", "list", "--json"];
    const listed = runtime.run("codex", listArgs, { stdout: "capture", stderr: "capture" });

    if (listed.status !== 0) {
      failures.push({
        diagnostic: sanitizeDiagnostic(`${listed.stdout}\n${listed.stderr}`),
        summary: `${LABEL}: codex ${listArgs.join(" ")} (exit ${listed.status})`,
      });

      return;
    }

    const installed = decodeOrThrow(
      Schema.fromJsonString(CodexPluginList),
      listed.stdout,
      (detail) => `unexpected plugin list: ${detail}`,
    ).installed.filter((plugin) => plugin.installed);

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

      return pluginRules(rulesDir);
    });

    if (fragments.length === 0) {
      if (lstatSync(target, { throwIfNoEntry: false }) !== undefined) {
        rmSync(target, { force: true });
        writeLine(runtime.stdout, `${LABEL}: removed ${target}; no Codex plugin ships rules`);
      }

      return;
    }

    const contents = `${fragments.join("\n\n")}\n`;
    const info = lstatSync(target, { throwIfNoEntry: false });

    if (
      currentContents(target) === contents &&
      info !== undefined &&
      (info.mode & 0o777) === 0o600
    ) {
      return;
    }

    mkdirSync(codexHome, { recursive: true, mode: 0o700 });
    writeFileAtomic(target, contents);
    writeLine(runtime.stdout, `${LABEL}: wrote ${target}`);
  } catch (error) {
    failures.push({ summary: LABEL, diagnostic: errorMessage(error) });
  }
}
