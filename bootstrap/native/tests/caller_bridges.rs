//! Installed native scheduler and cached command contracts.
#![cfg(feature = "test-chezmoi")]
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;
use std::{fs, io};
use wait_timeout::ChildExt;

#[path = "support/script.rs"]
mod script;
use script::executable;

fn run(home: &Path, command: &mut Command, code: i32) -> io::Result<Output> {
    let mut child = command
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("PATH", format!("{}/bin:/usr/bin:/bin", home.display()))
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if child.wait_timeout(Duration::from_secs(20))?.is_none() {
        child.kill()?;
        child.wait()?;
        panic!("{command:?} timed out");
    }
    let out = child.wait_with_output()?;
    assert_eq!(out.status.code(), Some(code), "{command:?}: {out:?}");
    assert!(!home.join("old checkout/node_modules").try_exists()?);
    Ok(out)
}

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
    assert_eq!(
        include_str!("../../../dotfiles"),
        include_str!("../entry.sh")
    );
    let mut expected = vec![repo.join("dotfiles").display().to_string()];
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
        let command = format!("\"{}/dotfiles\" {action}{flags}", repo.display());
        assert_eq!(commands[name].as_str(), Some(command.as_str()), "{name}");
    }
    Ok(())
}

#[test]
fn cached_topgrade_commands_follow_the_new_launcher_after_upgrade() -> io::Result<()> {
    let tmp = tempfile::Builder::new()
        .prefix("cached $HOME & `` tasks ")
        .tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = home.join("old checkout");
    let path = home.join("topgrade.toml");
    fs::write(&path, render(&home, &repo, TOPGRADE, false)?)?;
    let config: toml::Table = fs::read_to_string(&path)?.parse().unwrap();
    let cached = config["commands"].as_table().unwrap();
    assert_eq!(cached.len(), 4);

    // Topgrade keeps commands in memory even if convergence replaces its config.
    fs::write(&path, render(&home, &repo, TOPGRADE, true)?)?;
    fs::create_dir_all(repo.join("bootstrap/native"))?;
    executable(&repo.join("dotfiles"), include_str!("../entry.sh"))?;
    fs::write(
        repo.join("bootstrap/native/launch.sh"),
        r#"set -eu
test "$GIT_TERMINAL_PROMPT" = 0
printf '%s\n' "$PWD" "$@"
exit 37
"#,
    )?;
    fs::create_dir(home.join("bin"))?;
    executable(&home.join("bin/mise"), "#!/bin/sh\nexit 91\n")?;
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
        let mut expected = vec![format!("{}/dotfiles", repo.display()), task.to_owned()];
        expected.extend(flags.iter().map(|s| s.to_string()));
        assert_eq!(
            String::from_utf8(words.stdout).unwrap(),
            expected.join("\0") + "\0",
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn installed_jobs_retry_failed_downloads_before_running_the_payload() -> io::Result<()> {
    use sha2::{Digest, Sha256};
    let tmp = tempfile::Builder::new()
        .prefix("scheduled home ")
        .tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = home.join("old checkout");
    let native = repo.join("bootstrap/native");
    fs::create_dir_all(&native)?;
    let launcher = repo.join("dotfiles");
    executable(&launcher, include_str!("../../../dotfiles"))?;
    // Local pin and a closed mise fixture keep release installation offline.
    let launch = include_str!("../launch.sh");
    let line = launch
        .lines()
        .find(|l| l.starts_with("base=https://"))
        .unwrap();
    fs::write(
        native.join("launch.sh"),
        launch.replace(line, "base=file:///fixture"),
    )?;
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "Darwin-arm64",
        ("linux", "x86_64") => "Linux-x86_64",
        ("linux", "aarch64") => "Linux-aarch64",
        _ => return Ok(()),
    };
    let cli = Path::new(env!("CARGO_BIN_EXE_dotfiles"));
    fs::create_dir(home.join("release"))?;
    fs::copy(cli, home.join("release/dotfiles"))?;
    let digest = hex::encode(Sha256::digest(fs::read(cli)?));
    fs::write(
        native.join(format!("{platform}.pin")),
        format!("1.2.3 {} {digest}\n", "0".repeat(64)),
    )?;
    fs::create_dir(home.join("bin"))?;
    executable(
        &home.join("bin/mise"),
        r#"#!/bin/sh
set -eu
test "$1" = --no-config
case "$2" in
    where) test -f "$HOME/installed"; echo "$HOME/release";;
    install) echo install >> "$HOME/actions"; test -f "$HOME/archive" || exit 42; : > "$HOME/installed";;
    *) exit 91;;
esac
"#,
    )?;
    let payload = home.join(".local/share/mise/shims/topgrade");
    fs::create_dir_all(payload.parent().unwrap())?;
    executable(
        &payload,
        r#"#!/bin/sh
set -eu
test "$GIT_TERMINAL_PROMPT" = 0
test "$PWD" = "$HOME"
printf '%s\n' payload "$@" >> "$HOME/actions"
"#,
    )?;
    let config = home.join(".config/topgrade.toml");
    fs::create_dir(home.join(".config"))?;
    fs::write(&config, render(&home, &repo, TOPGRADE, false)?)?;
    let mut flags = vec![
        "--config",
        config.to_str().unwrap(),
        "--no-tmux",
        "--no-ask-retry",
        "--only",
    ];
    if cfg!(target_os = "macos") {
        flags.extend(["brew_formula", "brew_cask"]);
    }
    flags.extend([
        "github_cli_extensions",
        "custom_commands",
        "--notify-end",
        "on_failure",
        "--yes",
    ]);
    let record = home.join(".local/state/dotfiles/updates/software-update.json");
    let mut expected = String::new();
    for (install, status) in [(true, 42), (true, 0), (false, 0)] {
        if status == 0 {
            fs::write(home.join("archive"), "")?;
        }
        run(
            &home,
            Command::new(&launcher)
                .args(["software-update", "--"])
                .arg(&payload)
                .args(&flags),
            status,
        )?;
        if install {
            expected.push_str("install\n");
        }
        if status == 0 {
            expected.push_str(&format!("payload\n{}\n", flags.join("\n")));
            let receipt: serde_json::Value = serde_json::from_slice(&fs::read(&record)?)?;
            assert_eq!(receipt["exitCode"], 0);
            assert_eq!(receipt["state"], "finished");
            fs::remove_file(&record)?;
        } else {
            assert!(!record.try_exists()?);
        }
        assert_eq!(fs::read_to_string(home.join("actions"))?, expected);
    }
    Ok(())
}
