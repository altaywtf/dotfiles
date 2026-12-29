use std::path::Path;

fn script(name: &str) -> bool {
    matches!(
        name.trim_end_matches(".tmpl").rsplit_once('.'),
        Some((
            _,
            "ts" | "tsx" | "cts" | "mts" | "js" | "jsx" | "mjs" | "cjs"
        ))
    )
}

fn profile_pin(path: &str, line: &str) -> bool {
    if !path.starts_with("chezmoi/.chezmoitemplates/") || !path.ends_with("/mise.toml") {
        return false;
    }
    let Some((key, value)) = line.split_once('=') else {
        return false;
    };
    let key = key.trim().trim_matches('"');
    (matches!(key, "node" | "pnpm" | "bun") || key.starts_with("npm:"))
        && value.trim().starts_with('"')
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
    lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|word| {
            matches!(
                word,
                "node"
                    | "nodejs"
                    | "node_modules"
                    | "npm"
                    | "npx"
                    | "pnpm"
                    | "corepack"
                    | "bun"
                    | "bunx"
                    | "deno"
                    | "yarn"
                    | "tsx"
                    | "tsc"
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
            "github-script",
            "process.env",
            "require(",
            "console.log(",
        ]
        .iter()
        .any(|pattern| lower.contains(pattern))
}

pub fn findings(path: &str, text: &str) -> Vec<(usize, &'static str)> {
    if matches!(
        path,
        "verify/tooling/main.rs"
            | "verify/tooling/inventory.rs"
            | "bootstrap/native/tests/tooling.rs"
    ) {
        return vec![];
    }
    let name = Path::new(path).file_name().unwrap().to_str().unwrap();
    if script(name) {
        let mut users = vec![(1, "source")];
        for (index, line) in text.lines().enumerate() {
            if let Some(package) = dependency(line) {
                users.push((index + 1, package));
            }
        }
        return users;
    }
    if matches!(
        name,
        ".node-version"
            | ".nvmrc"
            | ".npmrc"
            | "package.json"
            | "pnpm-lock.yaml"
            | "pnpm-workspace.yaml"
            | "package-lock.json"
            | "tsconfig.json"
            | "yarn.lock"
            | "bun.lock"
    ) {
        return vec![(1, "tooling")];
    }
    let mut tools = false;
    text.lines()
        .enumerate()
        .filter_map(|(index, line)| {
            if line.trim_start().starts_with('[') {
                tools = line.trim() == "[tools]";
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
