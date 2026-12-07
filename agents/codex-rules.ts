import {
  chmodSync,
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { join, resolve } from "node:path";
import { Schema } from "effect";
import parseFrontmatter from "front-matter";

import { errorMessage, sanitizeDiagnostic } from "../lib/diagnostics.ts";
import { decodeOrThrow } from "./decode.ts";
import type { SyncFailure } from "./harness.ts";
import { writeLine } from "./runtime.ts";
import type { Runtime } from "./runtime.ts";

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

function exists(path: string): boolean {
  try {
    lstatSync(path);

    return true;
  } catch {
    return false;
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

    const fragments = plugins.flatMap((plugin) => {
      const entry = installed.find(
        (candidate) =>
          candidate.name === plugin.name && candidate.marketplaceName === plugin.marketplaceId,
      );

      return entry === undefined
        ? []
        : pluginRules(
            join(
              codexHome,
              "plugins/cache",
              entry.marketplaceName,
              entry.name,
              entry.version,
              "rules",
            ),
          );
    });

    if (fragments.length === 0) {
      if (exists(target)) {
        rmSync(target, { force: true });
        writeLine(runtime.stdout, `${LABEL}: removed ${target}; no Codex plugin ships rules`);
      }

      return;
    }

    const contents = `${fragments.join("\n\n")}\n`;

    if (currentContents(target) === contents) {
      return;
    }

    mkdirSync(codexHome, { recursive: true, mode: 0o700 });
    const temporary = join(codexHome, `.AGENTS.md.${process.pid}`);
    writeFileSync(temporary, contents, { mode: 0o600 });
    chmodSync(temporary, 0o600);
    rmSync(target, { force: true });
    renameSync(temporary, target);
    writeLine(runtime.stdout, `${LABEL}: wrote ${target}`);
  } catch (error) {
    failures.push({ summary: LABEL, diagnostic: errorMessage(error) });
  }
}
