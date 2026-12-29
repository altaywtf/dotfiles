//! Transitional tests for commands already installed by older profiles.
//! Run with pinned Node and chezmoi on PATH: cargo test --test caller_bridges -- --ignored
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;
use std::{fs, io};
use wait_timeout::ChildExt;

fn executable(path: &Path, script: &str) -> io::Result<()> {
    fs::write(path, script)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

fn bridge(home: &Path, files: &[&str]) -> io::Result<PathBuf> {
    let repo = home.join("old checkout");
    fs::create_dir_all(repo.join("maintenance"))?;
    fs::create_dir_all(repo.join("bootstrap/native"))?;
    fs::create_dir_all(home.join(".local/share/mise/installs/node/latest/bin"))?;
    let node = Command::new("node")
        .args(["-p", "process.execPath"])
        .output()?;
    assert!(node.status.success(), "{node:?}");
    symlink(
        String::from_utf8(node.stdout).unwrap().trim(),
        home.join(".local/share/mise/installs/node/latest/bin/node"),
    )?;
    for file in files {
        let path = format!("maintenance/{file}.ts");
        fs::copy(Path::new("../..").join(&path), repo.join(path))?;
    }
    Ok(repo)
}

fn run(home: &Path, command: &mut Command, code: i32) -> io::Result<Output> {
    let mut child = command
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env(
            "PATH",
            format!(
                "{}/.local/share/mise/installs/node/latest/bin:/usr/bin:/bin",
                home.display()
            ),
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if child.wait_timeout(Duration::from_secs(5))?.is_none() {
        child.kill()?;
        child.wait()?;
        panic!("{command:?} timed out");
    }
    let out = child.wait_with_output()?;
    assert_eq!(out.status.code(), Some(code), "{command:?}: {out:?}");
    assert!(!home.join("old checkout/node_modules").try_exists()?);
    Ok(out)
}

#[test]
#[ignore = "requires the installed Node runtime, outside native packaging"]
fn installed_jobs_retry_downloads_and_repair_old_configs() -> io::Result<()> {
    for daemon in [false, true] {
        if daemon && !cfg!(target_os = "macos") {
            continue;
        }
        let tmp = tempfile::Builder::new()
            .prefix("scheduled home ")
            .tempdir()?;
        let home = tmp.path().canonicalize()?;
        let repo = bridge(&home, &["run", "topgrade-config", "repair-topgrade"])?;
        fs::copy("../../package.json", repo.join("package.json"))?;
        let marker = repo.join("bootstrap/native/active");
        fs::write(&marker, "")?;
        let launcher = repo.join("dotfiles");
        executable(
            &launcher,
            r#"#!/bin/sh
set -eu
test "$GIT_TERMINAL_PROMPT" = 0
printf '%s\n' launcher "$PWD" "$@" >> "$HOME/trace"
test -f "$HOME/archive" || exit 42
shift 2
exec "$@"
"#,
        )?;
        let topgrade = home.join(".local/share/mise/shims/topgrade");
        fs::create_dir_all(topgrade.parent().unwrap())?;
        executable(
            &topgrade,
            "#!/bin/sh\nprintf '%s\\n' topgrade \"$PWD\" \"$@\" >> \"$HOME/trace\"\n",
        )?;
        let config = home.join(".config/topgrade.toml");
        fs::create_dir(home.join(".config"))?;
        fs::write(&config, "[misc]\nonly = [\"custom_commands\"]\n")?;
        let mut steps = vec!["--only"];
        if cfg!(target_os = "macos") {
            steps.extend(["brew_formula", "brew_cask"]);
        }
        steps.extend(["github_cli_extensions", "custom_commands"]);
        let mut old = vec!["--config", config.to_str().unwrap()];
        let mut current = old.clone();
        if daemon {
            old.extend(&steps);
            current.extend(&steps);
        }
        for flags in [&mut old, &mut current] {
            flags.extend(["--no-tmux", "--no-ask-retry"]);
        }
        old.push("--no-self-update");
        if !daemon {
            current.extend(steps);
        }
        for flags in [&mut old, &mut current] {
            flags.extend([
                "--notify-end",
                if daemon { "never" } else { "on_failure" },
                "--yes",
            ]);
        }
        let slot = |code| {
            run(
                &home,
                Command::new(home.join(".local/share/mise/installs/node/latest/bin/node"))
                    .arg(repo.join("maintenance/run.ts"))
                    .args(["software-update", "--"])
                    .arg(&topgrade)
                    .args(&old),
                code,
            )
        };
        let mut expected = String::new();
        for code in [42, 0, 0] {
            if code == 0 {
                fs::write(home.join("archive"), "")?;
            }
            slot(code)?;
            let flags = current.join("\n");
            expected.push_str(&format!(
                "launcher\n{}\nsoftware-update\n--\n{}\n{flags}\n",
                home.display(),
                topgrade.display()
            ));
            if code == 0 {
                expected.push_str(&format!("topgrade\n{}\n{flags}\n", home.display()));
            }
            assert_eq!(fs::read_to_string(home.join("trace"))?, expected);
        }
        fs::write(&config, "[misc]\nno_self_update = true\n")?;
        executable(
            &launcher,
            r#"#!/bin/sh
if test "$1" = software-update; then shift 2; exec "$@"; fi
test "$1" = converge || exit 91
echo converge
"#,
        )?;
        let skipped = slot(1)?;
        assert_eq!(skipped.stdout, b"converge\n");
        assert!(String::from_utf8_lossy(&skipped.stderr).contains("still needs repair"));
        fs::remove_file(marker)?;
        fs::write(
            repo.join("maintenance/run-legacy.ts"),
            "export function main(args) { process.execve(args[2], args.slice(2), process.env); }",
        )?;
        let converge = repo.join("maintenance/converge.ts");
        fs::write(&converge, "process.exit(0)")?;
        slot(1)?;
        fs::remove_file(&config)?;
        let missing = slot(1)?;
        let error = String::from_utf8_lossy(&missing.stderr);
        assert!(
            error.lines().any(
                |line| line.contains("still needs repair") && line.contains("./dotfiles apply")
            )
        );
        assert!(!error.contains("at readFileSync"));
        fs::write(&converge, "process.exit(37)")?;
        slot(37)?;
        fs::write(
            converge,
            r#"import {writeFileSync} from "node:fs";
writeFileSync(process.env.HOME + "/.config/topgrade.toml", '[misc]\nonly = ["custom_commands"]\n');"#,
        )?;
        slot(0)?;
    }
    Ok(())
}

#[test]
#[ignore = "requires installed Node and chezmoi, outside native packaging"]
fn cached_topgrade_commands_follow_the_new_launcher_after_upgrade() -> io::Result<()> {
    let tmp = tempfile::Builder::new().prefix("cached tasks ").tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = bridge(
        &home,
        &["installed-task", "converge", "transcripts", "hygiene"],
    )?;
    let source = repo.join("chezmoi");
    fs::create_dir_all(source.join("private_dot_config"))?;
    let template = "private_dot_config/topgrade.toml.tmpl";
    fs::copy(
        Path::new("../../chezmoi").join(template),
        source.join(template),
    )?;
    let rendered = Command::new("chezmoi")
        .env_clear()
        .env("HOME", &home)
        .env("PATH", std::env::var_os("PATH").unwrap())
        .arg("--source")
        .arg(source)
        .arg("--destination")
        .arg(&home)
        .args(["--override-data", r#"{"temporarySource":false}"#, "cat"])
        .arg(home.join(".config/topgrade.toml"))
        .output()?;
    assert!(rendered.status.success(), "{rendered:?}");
    let config: toml::Table = String::from_utf8(rendered.stdout).unwrap().parse().unwrap();
    let cached = config["commands"].as_table().unwrap();
    assert_eq!(cached.len(), 4);

    // Topgrade keeps commands in memory even if convergence replaces its config.
    fs::write(repo.join("bootstrap/native/active"), "")?;
    executable(&repo.join("dotfiles"), include_str!("../entry.sh"))?;
    fs::write(
        repo.join("bootstrap/native/launch.sh"),
        r#"set -eu
test "$GIT_TERMINAL_PROMPT" = 0
printf '%s\n' "$PWD" "$@"
exit 37
"#,
    )?;
    symlink(
        "/usr/bin/false",
        home.join(".local/share/mise/installs/node/latest/bin/mise"),
    )?;
    for (name, args) in [
        ("Managed dotfiles", "converge"),
        ("Codex history", "transcripts\n--history\n--scheduled"),
        ("Transcript archive", "transcripts\n--scheduled"),
        ("Host hygiene", "hygiene\n--apply\n--scheduled"),
    ] {
        let out = run(
            &home,
            Command::new("/bin/sh").args(["-c", cached[name].as_str().unwrap()]),
            37,
        )?;
        assert_eq!(
            out.stdout,
            format!("{}\n{args}\n", repo.display()).as_bytes()
        );
    }
    Ok(())
}
