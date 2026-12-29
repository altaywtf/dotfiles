//! Standalone installed-job rehearsal. See INSTALLED.md for build and safety boundaries.
mod managers;
use dotfiles::Transaction;
use serde_json::Value;
use std::{
    env, fs, io,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const MAC: bool = cfg!(target_os = "macos");
const PLIST: &str = "private_Library/LaunchAgents/local.dotfiles.software-update.plist.tmpl";
const SERVICE: &str = "private_dot_config/systemd/user/dotfiles-software-update.service.tmpl";
const TIMER: &str = "private_dot_config/systemd/user/dotfiles-software-update.timer";
const STATE: &str = ".local/state/dotfiles/updates";
const NODE: &str = ".local/share/mise/installs/node/latest/bin/node";
const PAYLOAD: &str = ".local/share/mise/shims/topgrade";

fn render(root: &Path, home: &Path, profile: &str, native: bool) -> io::Result<Vec<String>> {
    let source = home.join("repo/chezmoi");
    for file in [".chezmoiignore.tmpl", PLIST, SERVICE, TIMER] {
        let path = source.join(file);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::copy(root.join("chezmoi").join(file), path)?;
    }
    let tx = Transaction::begin(home, &["plan", "maintain"].map(String::from))?;
    assert_eq!(tx.target().name(), profile);
    tx.apply_managed(&source, false)?;
    tx.finish()?;
    let plist = home.join("Library/LaunchAgents/local.dotfiles.software-update.plist");
    let service = home.join(".config/systemd/user/dotfiles-software-update.service");
    assert_eq!(plist.try_exists()?, MAC);
    assert_eq!(service.try_exists()?, !MAC);
    assert_eq!(service.with_extension("timer").try_exists()?, !MAC);
    // Fail closed on any extra flag, second executable or unexpected path. Never
    // hand the full rendered file (which includes automatic triggers) to a manager.
    let text = fs::read_to_string(if MAC { plist } else { service })?;
    let mut args = if native {
        vec![home.join("repo/dotfiles")]
    } else {
        vec![home.join(NODE), home.join("repo/maintenance/run.ts")]
    }
    .into_iter()
    .map(|p| p.display().to_string())
    .collect::<Vec<_>>();
    args.extend([
        "software-update".into(),
        "--".into(),
        home.join(PAYLOAD).display().to_string(),
        "--config".into(),
        home.join(".config/topgrade.toml").display().to_string(),
    ]);
    args.extend(["--no-tmux", "--no-ask-retry", "--only"].map(String::from));
    if MAC {
        args.extend(["brew_formula", "brew_cask"].map(String::from));
    }
    args.extend(
        [
            "github_cli_extensions",
            "custom_commands",
            "--notify-end",
            "on_failure",
            "--yes",
        ]
        .map(String::from),
    );
    let actual = if MAC {
        let (_, tail) = text.split_once("<key>ProgramArguments</key>").unwrap();
        let (array, _) = tail.split_once("</array>").unwrap();
        array
            .split("<string>")
            .skip(1)
            .map(|s| s.split_once("</string>").unwrap().0.to_owned())
            .collect::<Vec<_>>()
    } else {
        let lines: Vec<_> = text
            .lines()
            .filter_map(|l| l.trim().strip_prefix("ExecStart="))
            .collect();
        assert_eq!(lines.len(), 1);
        lines[0]
            .split_ascii_whitespace()
            .map(|s| {
                s.strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .unwrap_or(s)
                    .to_owned()
            })
            .collect()
    };
    assert_eq!(actual, args, "unexpected installed caller");
    Ok(actual)
}

fn fixture(home: &Path, old: &Path, cli: &Path, node: &Path, profile: &str) -> io::Result<()> {
    for file in [
        "maintenance/run.ts",
        "maintenance/topgrade-config.ts",
        "package.json",
    ] {
        let path = home.join("repo").join(file);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::copy(old.join(file), path)?;
    }
    fs::create_dir_all(home.join("repo/bootstrap/native"))?;
    fs::write(home.join("repo/bootstrap/native/active"), "")?;
    fs::copy(cli, home.join("repo/dotfiles"))?;
    fs::create_dir_all(home.join(NODE).parent().unwrap())?;
    symlink(node, home.join(NODE))?;
    fs::create_dir_all(home.join(".config/dotfiles"))?;
    fs::write(
        home.join(".config/dotfiles/profile"),
        format!("{profile}\n"),
    )?;
    fs::create_dir_all(home.join(STATE))?;
    let payload = home.join(PAYLOAD);
    fs::create_dir_all(payload.parent().unwrap())?;
    fs::write(
        &payload,
        r#"#!/bin/sh
set -eu
test "$PWD" = "$HOME"
test "$0" = "$HOME/.local/share/mise/shims/topgrade"
cp "$HOME/.local/state/dotfiles/updates/software-update.json" "$HOME/running"
printf '%s\n' "$@" >> "$HOME/invocation"
"#,
    )?;
    fs::set_permissions(payload, fs::Permissions::from_mode(0o700))
}

fn receipt(home: &Path, args: &[String]) -> io::Result<String> {
    let path = home.join(STATE).join("software-update.json");
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if path.try_exists()? {
            let data: Value = serde_json::from_slice(&fs::read(&path)?)?;
            if data["state"] == "finished" {
                let running: Value = serde_json::from_slice(&fs::read(home.join("running"))?)?;
                assert_eq!(running["state"], "running");
                for key in ["job", "version", "startedAt"] {
                    assert_eq!(data[key], running[key]);
                }
                assert_eq!(data["version"], 1);
                assert_eq!(data["job"], "software-update");
                assert_eq!(data["exitCode"], 0);
                assert!(
                    data["finishedAt"].as_str().unwrap() >= data["startedAt"].as_str().unwrap()
                );
                let flags = args.iter().position(|a| a == "--config").unwrap();
                assert_eq!(
                    fs::read_to_string(home.join("invocation"))?,
                    args[flags..].join("\n") + "\n"
                );
                println!("{data}");
                return Ok(data["startedAt"].as_str().unwrap().into());
            }
        }
        assert!(Instant::now() < end, "missing fresh receipt");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn main() -> io::Result<()> {
    let [_, mode, old, new, node]: [String; 5] = env::args()
        .collect::<Vec<_>>()
        .try_into()
        .expect("MODE OLD NEW NODE");
    assert!(!rustix::process::getuid().is_root());
    let parent = match mode.as_str() {
        "offline" => env::temp_dir(),
        "hosted" => managers::hosted()?,
        _ => panic!("expected offline or hosted"),
    };
    let old = PathBuf::from(old).canonicalize()?;
    let new = PathBuf::from(new).canonicalize()?;
    let node = PathBuf::from(node).canonicalize()?;
    let cli = env::current_exe()?.with_file_name("dotfiles");
    assert!(cli.symlink_metadata()?.is_file());
    let profile = if MAC {
        "workstation personal"
    } else {
        "devbox personal"
    };
    for disabled in [true, false] {
        let tmp = tempfile::Builder::new()
            .prefix("job-lab-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&parent)?;
        let home = tmp.path().canonicalize()?;
        assert!(
            home.as_os_str()
                .as_encoded_bytes()
                .iter()
                .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(c))
        );
        fixture(&home, &old, &cli, &node, profile)?;
        let marker = home.join(STATE).join("software-update.disabled");
        let record = home.join(STATE).join("software-update.json");
        if disabled {
            fs::write(&marker, "")?;
        }
        let mut manager = if mode == "hosted" {
            Some(managers::Job::new(&home)?)
        } else {
            None
        };
        let mut previous = None;
        for (root, native) in [(&old, false), (&new, true)] {
            let args = render(root, &home, profile, native)?;
            assert_eq!(marker.try_exists()?, disabled);
            assert!(
                !home
                    .join(STATE)
                    .join("software-update.pending")
                    .try_exists()?
            );
            if marker.try_exists()? {
                if let Some(job) = &manager {
                    job.absent()?;
                }
                assert!(!record.try_exists()? && !home.join("invocation").try_exists()?);
                println!("{profile}: disabled; caller left unloaded");
                continue;
            }
            if native {
                fs::remove_file(home.join(NODE))?;
                fs::remove_file(home.join("repo/maintenance/run.ts"))?;
                for path in [
                    record.clone(),
                    home.join("running"),
                    home.join("invocation"),
                ] {
                    fs::remove_file(path)?;
                }
            }
            println!("{profile}: {args:?}");
            if let Some(job) = &mut manager {
                job.start(&args)?;
            } else {
                let status = Command::new(&args[0])
                    .args(&args[1..])
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("HOME", &home)
                    .current_dir(&home)
                    .status()?;
                assert!(status.success(), "{status}");
            }
            let started = receipt(&home, &args)?;
            assert_ne!(previous.as_ref(), Some(&started), "replayed receipt");
            previous = Some(started);
            if let Some(job) = &mut manager {
                job.stop()?;
            }
        }
        assert_eq!(record.try_exists()?, !disabled, "unexpected enrollment");
        assert_eq!(home.join("invocation").try_exists()?, !disabled);
        assert_eq!(marker.try_exists()?, disabled);
        assert_eq!(
            fs::read_to_string(home.join(".config/dotfiles/profile"))?,
            format!("{profile}\n")
        );
    }
    Ok(())
}
