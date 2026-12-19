import { existsSync, readdirSync, readFileSync, lstatSync, rmSync } from "node:fs";
import { createHash } from "node:crypto";
import { writeFileAtomic } from "../lib/atomic-write.ts";
import { writeLine, type Runtime } from "./runtime.ts";
import { join } from "node:path";
import parseFrontmatter from "front-matter";

const digest = (value: string) => createHash("sha256").update(value).digest("hex");

export function ownedRule(runtime: Runtime, path: string) {
  const home = runtime.env.HOME;

  if (!home) {
    throw new Error("HOME is required to manage rules");
  }

  const receipt = join(home, ".local/state/dotfiles/agents/rules", digest(path));
  const info = lstatSync(receipt, { throwIfNoEntry: false });

  const previous =
    info?.isFile() && info.uid === process.getuid?.() && !(info.mode & 0o022)
      ? readFileSync(receipt, "utf8")
      : undefined;

  return {
    canChange(current: string | undefined) {
      if (current !== undefined && digest(current) === previous) {
        return true;
      }

      writeLine(
        runtime.stderr,
        `Kept modified or unverified rule at ${path}; review it, move it aside and rerun mise run agents:sync to regenerate selected rules`,
      );

      return false;
    },
    remember(contents: string) {
      const hash = digest(contents);

      if (previous !== hash) {
        writeFileAtomic(receipt, hash);
      }
    },
    remove() {
      rmSync(path, { force: true });
      rmSync(receipt, { force: true });
    },
  };
}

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

export function pluginRules(rulesDir: string) {
  if (!existsSync(rulesDir)) {
    return [];
  }

  return readdirSync(rulesDir, { withFileTypes: true })
    .filter((entry) => entry.isFile() && entry.name.endsWith(".md"))
    .map((entry) => entry.name)
    .sort()
    .map((name) => ({
      name,
      body: ruleBody(join(rulesDir, name), readFileSync(join(rulesDir, name), "utf8")),
    }))
    .filter(({ body }) => body.length > 0);
}
