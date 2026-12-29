#[path = "../../../verify/tooling/inventory.rs"]
mod inventory;

use inventory::findings;

#[test]
fn repository_sources_and_pins_count_even_without_commands() {
    for path in [
        "build.ts",
        "tests/check.test.mts",
        "nested/worker.cjs",
        "chezmoi/hook.js.tmpl",
    ] {
        assert_eq!(findings(path, ""), [(1, "source")]);
    }
    for path in [
        ".node-version",
        "nested/package.json",
        "pnpm-lock.yaml",
        "tsconfig.json",
    ] {
        assert_eq!(findings(path, ""), [(1, "tooling")]);
    }
}

#[test]
fn locate_direct_dependency_users() {
    assert_eq!(
        findings(
            "vite.config.ts",
            "import rules from '@example/oxlint-config'"
        ),
        [(1, "source"), (1, "oxlint-config")]
    );
    let source = r#"import { readFile } from "node:fs/promises"
import { Effect } from 'effect'
import { test } from "vite-plus/test"
import { helper } from "./helper.ts"
const parser = await import("smol-toml")"#;
    assert_eq!(
        findings("check.test.ts", source),
        [
            (1, "source"),
            (1, "node"),
            (2, "effect"),
            (3, "vite-plus"),
            (5, "smol-toml")
        ]
    );
}

#[test]
fn only_profile_declarations_are_preserved() {
    let config = r#"[tools]
node = "26"
"npm:@example/app" = "1"
pnpm = "12"
[tasks.check]
run = "pnpm exec vp test""#;
    assert_eq!(
        findings("chezmoi/.chezmoitemplates/linux/mise.toml", config),
        [
            (2, "profile-pin"),
            (3, "profile-pin"),
            (4, "profile-pin"),
            (6, "installed-reference")
        ]
    );
    assert_eq!(
        findings("mise.toml", "node = \"26\""),
        [(1, "repository-reference")]
    );
}

#[test]
fn embedded_commands_survive_removal_of_standalone_sources() {
    for (path, command) in [
        ("dotfiles", "#!/usr/bin/env node"),
        (
            "verify/sandbox.sh",
            "node --input-type=module -e 'import {}'",
        ),
        (".github/workflows/check.yml", "uses: actions/setup-node@v6"),
        (
            ".github/workflows/check.yml",
            "uses: actions/github-script@v8",
        ),
        ("bootstrap/windows/run.ps1", "& $runtime .\\apply.ts"),
        ("maintenance.rs", r#"Command::new("pnpm")"#),
        ("mise.toml", "run = 'effect-tsgo vp check'"),
    ] {
        assert_eq!(
            findings(path, command),
            [(1, "repository-reference")],
            "{path}"
        );
    }
    let unit = "[Service]\nExecStart=\"/bin/node\" \"{{ .root }}/maintenance/run.ts\"";
    assert_eq!(
        findings("chezmoi/update.service.tmpl", unit),
        [(2, "installed-reference")]
    );
    assert!(
        findings(
            "chezmoi/update.service.tmpl",
            "[Service]\nExecStart=/bin/dotfiles maintain"
        )
        .is_empty()
    );
    assert!(findings("src/main.rs", "let nodes = effectful();").is_empty());
}
