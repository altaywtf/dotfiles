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
node = "26.15.1"
"npm:@openai/codex" = "0.180.0"
pnpm = "12.31.0"
[tasks.check]
run = "pnpm exec vp test""#;
    assert_eq!(
        findings("chezmoi/.chezmoitemplates/mise.toml", config),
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

#[test]
fn pins_cannot_hide_commands_or_unreviewed_packages() {
    let path = "chezmoi/.chezmoitemplates/mise.toml";
    for declaration in [
        "node = \"26\"",
        "node = \"26.0.1\" # pnpm exec",
        "node = \"$(node run)\"",
        "node = \"26.0.1\"; node -e 'run()'",
        "node = \"26.0.1",
        "\"npm:@example/app\" = \"1.0.0\"",
        "pnpm = { version = \"12.0.1\" }",
        "[tasks.install]\nnode = \"26.0.1\"",
        "run = '''\n[tools]\nnode = \"26.0.1\"\n'''",
    ] {
        let leads = findings(path, &format!("[tools]\n{declaration}"));
        assert_eq!(leads.len(), 1, "{declaration}");
        assert_eq!(leads[0].1, "installed-reference", "{declaration}");
    }
    for other in [
        "chezmoi/.chezmoitemplates/linux/mise.toml",
        "chezmoi/.chezmoitemplates/tasks/mise.toml",
        "chezmoi/dot_config/mise.toml.tmpl",
    ] {
        assert_eq!(
            findings(other, "[tools]\nnode = \"26.0.1\""),
            [(2, "installed-reference")]
        );
    }
}

#[test]
fn retirement_cli_checks_the_worktree_and_its_own_sources() {
    use std::{env, fs, path::Path, process::Command};
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    let binary = repo.join("tooling");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let main = "verify/tooling/main.rs";
    let detector = "verify/tooling/inventory.rs";
    let controls = "bootstrap/native/tests/tooling.rs";
    // A caller running inside a Git hook may have exported its own index.
    let isolated = |program: &Path| {
        let mut command = Command::new(program);
        command.current_dir(repo);
        for (key, _) in env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                command.env_remove(key);
            }
        }
        command
    };
    let git = |args: &[&str]| {
        assert!(
            isolated(Path::new("git"))
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    };
    git(&["init", "-q"]);
    let write = |path: &str, bytes: &[u8]| {
        let file = repo.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
        git(&["add", "-f", "--", path]);
    };
    for file in [main, detector, controls] {
        write(file, &fs::read(root.join(file)).unwrap());
    }
    assert!(
        Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .current_dir(repo)
            .args(["--edition=2024", main, "-o"])
            .arg(&binary)
            .status()
            .unwrap()
            .success()
    );
    let run = |args: &[&str], code| {
        let output = isolated(&binary).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        output
    };
    let strict = &["--fail-on-findings"];
    run(&["--unknown"], 2);
    run(strict, 0);
    write(
        "chezmoi/.chezmoitemplates/mise.toml",
        b"[tools]\nnode = \"26.0.1\"",
    );
    assert_eq!(
        run(strict, 0).stdout,
        b"profile-pin\t\"chezmoi/.chezmoitemplates/mise.toml\":2\n"
    );
    for (path, command, kind) in [
        ("job.MTS", "", "source"),
        ("nested/package.json.tmpl", "", "tooling"),
        ("chezmoi/private_dot_npmrc.tmpl", "", "tooling"),
        (
            "chezmoi/executable_hook.tmpl",
            "exec bunx formatter",
            "installed-reference",
        ),
        (
            "chezmoi/job.plist.tmpl",
            "<string>node</string>",
            "installed-reference",
        ),
        (
            ".github/actions/local/action.yml",
            "using: node24",
            "repository-reference",
        ),
        (
            ".github/workflows/build.yml",
            "run: corepack enable",
            "repository-reference",
        ),
        (
            "build.sh",
            "console.error('hidden')",
            "repository-reference",
        ),
        ("README.md", "pnpm test", "documentation"),
        (main, "Command::new(\"node\")", "repository-reference"),
        (detector, "Command::new(\"node\")", "repository-reference"),
        (controls, "Command::new(\"node\")", "repository-reference"),
    ] {
        let file = repo.join(path);
        let original = fs::read(&file).ok();
        write(path, command.as_bytes());
        let advisory = run(&[], 0);
        assert_eq!(advisory.stdout, run(strict, 1).stdout);
        assert!(
            String::from_utf8(advisory.stdout)
                .unwrap()
                .contains(&format!("{kind}\t{path:?}:1\n"))
        );
        if let Some(bytes) = original {
            write(path, &bytes);
        } else {
            git(&["rm", "-qf", "--", path]);
        }
    }
    run(strict, 0);
    write("job", b"safe");
    fs::write(repo.join("job"), "exec node").unwrap();
    run(strict, 1);
    for malformed in [b"node\0".as_slice(), b"\xff"] {
        write("job", malformed);
        for args in [&[][..], strict] {
            assert!(
                String::from_utf8(run(args, 2).stderr)
                    .unwrap()
                    .contains("job")
            );
        }
    }
    fs::remove_file(repo.join("job")).unwrap();
    run(strict, 2);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(main, repo.join("job")).unwrap();
        run(strict, 2);
    }
}
