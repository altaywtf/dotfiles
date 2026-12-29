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
        ("job", "process.stdout.write(result)"),
        ("tool", "await import('fs')"),
        ("job", "globalThis.run()"),
        ("build", "npx prettier --check ."),
        ("worker", "JSON.stringify(data)"),
        ("workflow.yml", "using: node22"),
        ("runner", r#"args = ["--loader", "worker.MJS"]"#),
        ("renamed", "import fs from 'fs'"),
        ("hook.tmpl", "export default async () => true"),
        ("copy.txt", "export const main = () => true"),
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
fn reviewed_table_heading_does_not_hide_stale_links_or_commands() {
    let heading = "| File      | Effect  |";
    let page = format!("{heading}\n| [old](../old.ts) | run |\n{heading} node");
    assert_eq!(
        findings("docs/agents.md", &page),
        [(2, "documentation"), (3, "documentation")]
    );
    assert_eq!(findings("other.md", heading), [(1, "documentation")]);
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
    let snapshot = || {
        let output = isolated(Path::new("git"))
            .arg("write-tree")
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let empty = snapshot();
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
    let run_against = |tree: &str, args: &[&str], code| {
        let output = isolated(&binary)
            .args(["--reviewed", tree])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        output
    };
    // Only the scanner's own sources are reviewed here.
    let own = snapshot();
    let run = |args: &[&str], code| run_against(&own, args, code);
    let strict = &["--fail-on-findings"];
    // Without its reviewed revision, the scan is incomplete.
    for args in [&[][..], strict, &["--reviewed"]] {
        assert_eq!(
            isolated(&binary).args(args).status().unwrap().code(),
            Some(2)
        );
    }
    run(&["--unknown"], 2);
    run(strict, 0);
    // The detector's own vocabulary shows once nothing is reviewed.
    let all = String::from_utf8(run_against(&empty, strict, 1).stdout).unwrap();
    assert!(all.contains(detector) && all.contains(controls));
    // A path and a previously reviewed line number alone cannot clear a hit.
    for (path, line, command, kind) in [
        ("AGENTS.md", 19, "Run pnpm test", "documentation"),
        (
            ".github/workflows/verify.yml",
            355,
            "run: node build.mjs",
            "repository-reference",
        ),
        (
            "chezmoi/.chezmoitemplates/mise-tasks.toml",
            6,
            "exec node build.js",
            "installed-reference",
        ),
        (
            "bootstrap/native/src/transaction/probes.rs",
            172,
            "node build.ts",
            "repository-reference",
        ),
        (
            "bootstrap/native/src/audit/adapters.rs",
            251,
            "actual-worker.cjs",
            "repository-reference",
        ),
        (
            "verify/sandbox.sh",
            157,
            "node maintenance/run.ts",
            "repository-reference",
        ),
    ] {
        write(path, b"safe");
        let file = repo.join(path);
        fs::write(&file, format!("{}{command}", "\n".repeat(line - 1))).unwrap();
        assert_eq!(
            String::from_utf8(run(strict, 1).stdout).unwrap(),
            format!("{kind}\t{path:?}:{line}\n")
        );
        // Once reviewed, the line may move. Edits, copies and other paths may not hide.
        write(path, command.as_bytes());
        let tree = snapshot();
        run_against(&tree, strict, 0);
        fs::write(&file, format!("safe\n{command}\nsafe")).unwrap();
        run_against(&tree, strict, 0);
        for (text, line) in [
            (format!("{command} --changed"), 1),
            (format!("{command}\nsafe\n{command}"), 3),
        ] {
            fs::write(&file, text).unwrap();
            assert_eq!(
                String::from_utf8(run_against(&tree, strict, 1).stdout).unwrap(),
                format!("{kind}\t{path:?}:{line}\n")
            );
        }
        git(&["rm", "-qf", "--", path]);
        write("copied", command.as_bytes());
        run_against(&tree, strict, 1);
        git(&["rm", "-qf", "--", "copied"]);
    }
    write(
        "chezmoi/.chezmoitemplates/mise.toml",
        b"[tools]\nnode = \"26.0.1\"",
    );
    assert_eq!(
        run(strict, 0).stdout,
        b"profile-pin\t\"chezmoi/.chezmoitemplates/mise.toml\":2\n"
    );
    write(
        "chezmoi/.chezmoitemplates/mise.toml",
        b"[tools]\nnode = \"26.0.1\"\n[tasks.test]\nrun = 'node -e \"console.log(1)\"'",
    );
    assert_eq!(
        run(strict, 1).stdout,
        b"profile-pin\t\"chezmoi/.chezmoitemplates/mise.toml\":2\ninstalled-reference\t\"chezmoi/.chezmoitemplates/mise.toml\":4\n"
    );
    git(&["rm", "-qf", "--", "chezmoi/.chezmoitemplates/mise.toml"]);
    write("job.js", b"export default () => 42");
    fs::copy(repo.join("job.js"), repo.join("copy")).unwrap();
    git(&["add", "copy"]);
    git(&["mv", "job.js", "renamed.txt"]);
    assert_eq!(
        run(strict, 1).stdout,
        b"repository-reference\t\"copy\":1\nrepository-reference\t\"renamed.txt\":1\n"
    );
    git(&["rm", "-qf", "--", "copy", "renamed.txt"]);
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
        // A review never clears a file that is itself source or tooling.
        let code = i32::from(matches!(kind, "source" | "tooling"));
        run_against(&snapshot(), strict, code);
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
        let tree = snapshot();
        run_against(&tree, strict, 0);
        fs::write(repo.join("job"), [malformed, b"changed"].concat()).unwrap();
        // The scan fails without hiding findings in later files.
        let all = String::from_utf8(run_against(&empty, strict, 2).stdout).unwrap();
        assert!(all.contains(detector));
    }
    fs::remove_file(repo.join("job")).unwrap();
    run(strict, 2);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(main, repo.join("job")).unwrap();
        run(strict, 2);
    }
}
