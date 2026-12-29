//! Transitional tests for commands already installed by older profiles.
//! Run with pinned Node and chezmoi on PATH: cargo test --test caller_bridges -- --ignored
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;
use std::{fs, io};
use wait_timeout::ChildExt;

#[path = "support/script.rs"]
mod script;
use script::executable;

fn bridge(home: &Path, files: &[&str]) -> io::Result<PathBuf> {
    let repo = home.join("old checkout");
    fs::create_dir_all(repo.join("maintenance"))?;
    fs::create_dir_all(repo.join("bootstrap/native"))?;
    fs::create_dir_all(home.join(".local/share/mise/installs/node/latest/bin"))?;
    let node = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("node"))
        .find(|path| path.is_file())
        .expect("put the installed Node binary on PATH");
    symlink(
        node.canonicalize()?,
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
        fs::write(repo.join("bootstrap/native/active"), "")?;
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
        executable(&launcher, REPAIR_LAUNCHER)?;
        let skipped = repair_cases(&home, slot)?;
        assert_eq!(skipped.stdout, b"converge\n");
    }
    Ok(())
}

const REPAIR_LAUNCHER: &str = r#"#!/bin/sh
if test "$1" = software-update; then shift 2; exec "$@"; fi
if test -f "${0%/*}/bootstrap/native/active"; then
    test "$1" = converge || exit 91
else
    test "$1" = maintain || exit 91
fi
echo "$1"
if test -f "$HOME/fail"; then exit 37; fi
if test -f "$HOME/repair"; then
    printf '%s\n' '[misc]' 'only = ["custom_commands"]' > "$HOME/.config/topgrade.toml"
fi
"#;

fn repair_cases(home: &Path, repair: impl Fn(i32) -> io::Result<Output>) -> io::Result<Output> {
    let config = home.join(".config/topgrade.toml");
    fs::write(&config, "[misc]\nno_self_update = true\n")?;
    let skipped = repair(1)?;
    assert!(String::from_utf8_lossy(&skipped.stderr).contains("still needs repair"));
    fs::remove_file(&config)?;
    let missing = repair(1)?;
    let error = String::from_utf8_lossy(&missing.stderr);
    assert!(
        error
            .lines()
            .any(|s| s.contains("still needs repair") && s.contains("./dotfiles apply"))
    );
    assert!(!error.contains("at readFileSync"));
    fs::write(home.join("fail"), "")?;
    repair(37)?;
    fs::remove_file(home.join("fail"))?;
    fs::write(home.join("repair"), "")?;
    repair(0)?;
    assert_eq!(
        fs::read_to_string(config)?,
        "[misc]\nonly = [\"custom_commands\"]\n"
    );
    Ok(skipped)
}

#[test]
#[ignore = "requires the installed Node runtime, outside native packaging"]
fn unmarked_repair_runs_legacy_convergence_and_rechecks_the_config() -> io::Result<()> {
    let tmp = tempfile::Builder::new().prefix("legacy user ").tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = bridge(
        &home,
        &[
            "repair-topgrade",
            "topgrade-config",
            "converge",
            "installed-task",
            "converge-legacy",
        ],
    )?;
    fs::create_dir(repo.join("lib"))?;
    for file in ["lib/lock.ts", "lib/diagnostics.ts", "package.json"] {
        fs::copy(Path::new("../..").join(file), repo.join(file))?;
    }
    fs::write(repo.join("mise.toml"), "")?;
    fs::create_dir_all(home.join(".local/bin"))?;
    executable(
        &home.join(".local/bin/mise"),
        "#!/bin/sh\ntest \"$1\" = trust && test \"$2\" = \"$PWD/mise.toml\"\n",
    )?;
    executable(&repo.join("dotfiles"), REPAIR_LAUNCHER)?;
    let git = |args: &[&str]| -> io::Result<()> {
        let out = Command::new("git")
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&repo)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.org",
            ])
            .args(args)
            .output()?;
        assert!(out.status.success(), "{args:?}: {out:?}");
        Ok(())
    };
    git(&["init", "-b", "main"])?;
    git(&["add", "."])?;
    git(&["commit", "-m", "fixture"])?;
    git(&["branch", "verified"])?;
    git(&["remote", "add", "origin", "."])?;
    git(&["fetch", "origin"])?;
    git(&["remote", "set-head", "origin", "main"])?;
    git(&["branch", "--set-upstream-to=origin/main"])?;
    // tests/updates.rs covers selection of run-legacy.ts. Start at its child command
    // here so the real repair and convergence scripts need no checkout packages.
    let repair = |code| {
        run(
            &home,
            Command::new("node").arg(repo.join("maintenance/repair-topgrade.ts")),
            code,
        )
    };
    fs::create_dir(home.join(".config"))?;
    let skipped = repair_cases(&home, repair)?;
    assert!(
        String::from_utf8_lossy(&skipped.stdout)
            .lines()
            .any(|s| s == "maintain")
    );
    Ok(())
}

#[cfg(feature = "test-chezmoi")]
const TOPGRADE: &str = "private_dot_config/topgrade.toml.tmpl";

fn render(home: &Path, repo: &Path, template: &str, temporary: bool) -> io::Result<String> {
    let source = repo.join("chezmoi");
    fs::create_dir_all(&source)?;
    fs::copy(
        Path::new("../../chezmoi").join(template),
        source.join("job.tmpl"),
    )?;
    let rendered = Command::new("chezmoi")
        .env_clear()
        .env("HOME", home)
        .env("PATH", std::env::var_os("PATH").unwrap())
        .arg("--source")
        .arg(source)
        .arg("--destination")
        .arg(home)
        .arg("--override-data")
        .arg(serde_json::json!({"temporarySource": temporary}).to_string())
        .arg("cat")
        .arg(home.join("job"))
        .output()?;
    assert!(rendered.status.success(), "{rendered:?}");
    Ok(String::from_utf8(rendered.stdout).unwrap())
}

#[test]
#[cfg(feature = "test-chezmoi")]
fn both_schedulers_and_topgrade_use_the_same_checkout_and_runtime() -> io::Result<()> {
    let tmp = tempfile::Builder::new().prefix("home & user ").tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = home.join("checkout & tools");
    let service = render(
        &home,
        &repo,
        "private_dot_config/systemd/user/dotfiles-software-update.service.tmpl",
        false,
    )?;
    let plist = render(
        &home,
        &repo,
        "private_Library/LaunchAgents/local.dotfiles.software-update.plist.tmpl",
        false,
    )?;
    let args = plist
        .split_once("<key>ProgramArguments</key>")
        .unwrap()
        .1
        .split_once("</array>")
        .unwrap()
        .0
        .split("<string>")
        .skip(1)
        .map(|s| {
            quick_xml::escape::unescape(s.split_once("</string>").unwrap().0)
                .unwrap()
                .into_owned()
        })
        .collect::<Vec<_>>();
    let config: toml::Table = render(&home, &repo, TOPGRADE, false)?.parse().unwrap();
    let temporary: toml::Table = render(&home, &repo, TOPGRADE, true)?.parse().unwrap();
    assert!(!temporary.contains_key("commands"));
    let commands = config["commands"].as_table().unwrap();
    assert_eq!(commands.len(), 4);
    let native = args[0] == repo.join("dotfiles").to_str().unwrap();
    let prefix = if native {
        assert!(
            Path::new("active").is_file(),
            "activate the launcher before switching jobs"
        );
        vec![repo.join("dotfiles")]
    } else {
        vec![
            home.join(".local/share/mise/installs/node/latest/bin/node"),
            repo.join("maintenance/run.ts"),
        ]
    };
    let mut expected: Vec<_> = prefix.iter().map(|p| p.display().to_string()).collect();
    expected.extend(["software-update", "--"].map(String::from));
    expected.push(
        home.join(".local/share/mise/shims/topgrade")
            .display()
            .to_string(),
    );
    expected.push("--config".into());
    expected.push(home.join(".config/topgrade.toml").display().to_string());
    expected.extend(["--no-tmux", "--no-ask-retry", "--only"].map(String::from));
    let brew_at = expected.len();
    expected.extend(
        [
            "github_cli_extensions",
            "custom_commands",
            "--notify-end",
            "on_failure",
            "--yes",
        ]
        .map(String::from),
    );
    let linux = expected
        .iter()
        .map(|s| {
            if s.starts_with('/') {
                format!("\"{s}\"")
            } else {
                s.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(
        service
            .lines()
            .filter_map(|s| s.strip_prefix("ExecStart="))
            .collect::<Vec<_>>(),
        [linux]
    );
    expected.splice(
        brew_at..brew_at,
        ["brew_formula", "brew_cask"].map(String::from),
    );
    assert_eq!(args, expected);
    for (name, action, flags) in [
        ("Managed dotfiles", "converge", ""),
        ("Codex history", "transcripts", " --history --scheduled"),
        ("Transcript archive", "transcripts", " --scheduled"),
        ("Host hygiene", "hygiene", " --apply --scheduled"),
    ] {
        let command = if native {
            format!("\"{}/dotfiles\" {action}{flags}", repo.display())
        } else {
            format!("node \"{}\"/maintenance/{action}.ts{flags}", repo.display())
        };
        assert_eq!(commands[name].as_str(), Some(command.as_str()), "{name}");
    }
    Ok(())
}

#[test]
#[ignore = "requires installed Node and chezmoi, outside native packaging"]
fn cached_topgrade_commands_follow_the_new_launcher_after_upgrade() -> io::Result<()> {
    let tmp = tempfile::Builder::new()
        .prefix("cached $HOME & `` tasks ")
        .tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = bridge(
        &home,
        &["installed-task", "converge", "transcripts", "hygiene"],
    )?;
    let config: toml::Table = render(
        &home,
        &repo,
        "../verify/lab/legacy-topgrade.toml.tmpl",
        false,
    )?
    .parse()
    .unwrap();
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

#[test]
#[cfg(feature = "test-chezmoi")]
fn topgrade_keeps_checkout_names_literal() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = home.join(r#"Ada's $HOME & "tools" \ marks `` ; [old]"#);
    let config: toml::Table = render(&home, &repo, TOPGRADE, false)?.parse().unwrap();
    for (name, task, flags) in [
        ("Managed dotfiles", "converge", &[][..]),
        (
            "Codex history",
            "transcripts",
            &["--history", "--scheduled"],
        ),
        ("Transcript archive", "transcripts", &["--scheduled"]),
        ("Host hygiene", "hygiene", &["--apply", "--scheduled"]),
    ] {
        // Inspect shell words without running the command or any updater.
        let command = config["commands"][name].as_str().unwrap();
        let words = Command::new("/bin/sh")
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &home)
            .current_dir(&home)
            .arg("-c")
            .arg(format!("printf '%s\\0' {command}"))
            .output()?;
        assert!(words.status.success(), "{words:?}");
        assert!(words.stderr.is_empty(), "{words:?}");
        let mut expected = if command.starts_with("node ") {
            vec![
                "node".to_owned(),
                format!("{}/maintenance/{task}.ts", repo.display()),
            ]
        } else {
            vec![format!("{}/dotfiles", repo.display()), task.to_owned()]
        };
        expected.extend(flags.iter().map(|s| s.to_string()));
        assert_eq!(
            String::from_utf8(words.stdout).unwrap(),
            expected.join("\0") + "\0",
            "{name}"
        );
    }
    Ok(())
}
