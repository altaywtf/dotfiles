use std::path::Path;

fn script(name: &str) -> bool {
    matches!(
        name.trim_end_matches(".tmpl").rsplit_once('.'),
        Some((
            _,
            "ts" | "tsx" | "cts" | "mts" | "js" | "jsx" | "mjs" | "cjs" | "es6"
        ))
    )
}

fn profile_pin(path: &str, line: &str) -> bool {
    if path != "chezmoi/.chezmoitemplates/mise.toml" {
        return false;
    }
    let Some((key, value)) = line.split_once('=') else {
        return false;
    };
    let Some(version) = value
        .trim()
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
    else {
        return false;
    };
    matches!(
        key.trim(),
        "node" | "pnpm" | "bun" | "\"npm:@playwright/cli\"" | "\"npm:@openai/codex\""
    ) && version.split('.').count() == 3
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

fn dependency(line: &str) -> Option<&'static str> {
    line.split(['"', '\''])
        .skip(1)
        .step_by(2)
        .find_map(|module| {
            if module.starts_with("node:") {
                return Some("node");
            }
            if let Some((scope, name)) = module.split_once('/')
                && scope.starts_with('@')
                && name.split('/').next() == Some("oxlint-config")
            {
                return Some("oxlint-config");
            }
            [
                "effect",
                "@effect/platform-node",
                "@effect/tsgo",
                "vite-plus",
                "vite",
                "front-matter",
                "smol-toml",
                "knip",
                "oxlint",
                "typescript",
            ]
            .into_iter()
            .find(|package| {
                module
                    .strip_prefix(package)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
        })
}

fn reference(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    // Module syntax can survive a copy into an extensionless hook or a template.
    if let Some(module) = lower.trim_start().strip_prefix("import ")
        && (module.contains(" from ") || module.trim_start().starts_with(['"', '\'']))
    {
        return true;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|word| {
            word.strip_prefix("node").is_some_and(|version| {
                !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit())
            }) || matches!(
                word,
                "node"
                    | "nodejs"
                    | "node_options"
                    | "node_path"
                    | "node_modules"
                    | "npm"
                    | "npx"
                    | "pnpm"
                    | "pnpx"
                    | "corepack"
                    | "bun"
                    | "bunx"
                    | "deno"
                    | "yarn"
                    | "yarnpkg"
                    | "jiti"
                    | "webpack"
                    | "eslint"
                    | "prettier"
                    | "tsx"
                    | "tsc"
                    | "tsserver"
                    | "esbuild"
                    | "biome"
                    | "typescript"
                    | "vite"
                    | "vitest"
                    | "vp"
                    | "effect"
                    | "tsgo"
                    | "oxlint"
                    | "knip"
            )
        })
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '.')
            .any(script)
        || [
            "package.json",
            "packagemanager",
            "pnpm-lock",
            "tsconfig.",
            "setup-node",
            "github-script",
            "process.env",
            "process.argv",
            "process.exit(",
            "process.exitcode",
            "process.stdout",
            "process.stderr",
            "process.execpath",
            "process.platform",
            "process.versions",
            "process.cwd(",
            "globalthis.",
            "buffer.from(",
            "json.stringify(",
            "import(",
            "import (",
            "import.meta.",
            "export default ",
            "export const ",
            "export function ",
            "export async function ",
            "export class ",
            "new promise(",
            "module.exports",
            "exports.handler",
            "require(",
            "require (",
            "console.log(",
            "console.error(",
            "console.warn(",
            "console.info(",
            "console.debug(",
            "actions/core",
        ]
        .iter()
        .any(|pattern| lower.contains(pattern))
}

pub fn findings(path: &str, text: &str) -> Vec<(usize, &'static str)> {
    let filename = Path::new(path)
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_ascii_lowercase();
    let name = filename.trim_end_matches(".tmpl");
    if script(name) {
        let mut users = vec![(1, "source")];
        for (index, line) in text.lines().enumerate() {
            if let Some(package) = dependency(line) {
                users.push((index + 1, package));
            }
        }
        return users;
    }
    let name = if path.starts_with("chezmoi/") {
        name.trim_start_matches("private_")
            .trim_start_matches("dot_")
    } else {
        name
    };
    if matches!(
        name,
        ".node-version"
            | "node-version"
            | ".nvmrc"
            | "nvmrc"
            | ".npmrc"
            | "npmrc"
            | ".yarnrc.yml"
            | "yarnrc.yml"
            | "npm-shrinkwrap.json"
            | "package.json"
            | "pnpm-lock.yaml"
            | "pnpm-workspace.yaml"
            | "package-lock.json"
            | "tsconfig.json"
            | "jsconfig.json"
            | "deno.json"
            | "deno.jsonc"
            | "deno.lock"
            | "yarn.lock"
            | "bun.lock"
            | "bun.lockb"
            | "bunfig.toml"
    ) || name.starts_with("tsconfig.") && name.ends_with(".json")
    {
        return vec![(1, "tooling")];
    }
    let mut tools = text.lines().next() == Some("[tools]");
    text.lines()
        .enumerate()
        .filter_map(|(index, line)| {
            if index > 0
                && (line.trim_start().starts_with('[')
                    || line.contains("\"\"\"")
                    || line.contains("'''"))
            {
                tools = false;
            }
            // The table describes file effects. Column widths change with the links.
            if path == "docs/agents.md"
                && line
                    .split_whitespace()
                    .eq(["|", "File", "|", "Effect", "|"])
            {
                return None;
            }
            let kind = if tools && profile_pin(path, line) {
                "profile-pin"
            } else if !reference(line) && dependency(line).is_none() {
                return None;
            } else if path.ends_with(".md") {
                "documentation"
            } else if path.starts_with("chezmoi/") {
                "installed-reference"
            } else {
                "repository-reference"
            };
            Some((index + 1, kind))
        })
        .collect()
}
