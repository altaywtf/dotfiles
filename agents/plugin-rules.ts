import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import parseFrontmatter from "front-matter";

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
