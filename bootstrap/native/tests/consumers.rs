use serde_json::Value;
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{fs, io};
use wait_timeout::ChildExt;

#[path = "support/script.rs"]
mod script;
use script::executable;

#[test]
fn mise_and_candidate_preserve_arguments_stdout_and_failure_status() -> io::Result<()> {
    let tmp = tempfile::Builder::new()
        .prefix("consumer tasks ")
        .tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = home.join("checkout");
    for dir in ["bin", "bootstrap/native"] {
        fs::create_dir_all(repo.join(dir))?;
    }
    fs::copy("../../mise.toml", repo.join("mise.toml"))?;
    executable(&repo.join("bin/node"), "#!/bin/sh\nexit 99\n")?;
    // Stop before scheduler control, even when this runs in a login session.
    fs::write(
        repo.join("bootstrap/native/launch.sh"),
        r#"set -eu
printf '%s\0' "$PWD" "$@" >> "$HOME/arguments"
echo '{"failed":1}'
exit 17
"#,
    )?;
    let path = std::env::join_paths(
        std::iter::once(repo.join("bin"))
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    for (task, args) in [
        (&["maintenance:enable"][..], &["schedule", "enable"][..]),
        (&["maintenance:disable"], &["schedule", "disable"]),
        (&["maintenance:update"], &["schedule", "run"]),
        (&["maintenance:status"], &["schedule", "status"]),
        (&["maintenance:transcripts"], &["transcripts"]),
        (
            &["maintenance:transcript-health"],
            &["transcripts", "--health"],
        ),
        (
            &["maintenance:transcript-history"],
            &["transcripts", "--history"],
        ),
        (&["maintenance:hygiene"], &["hygiene", "--dry-run"]),
        (&["maintenance:clean"], &["hygiene", "--apply"]),
        (&["verify:devbox-services"], &["devbox-services"]),
        (
            &["verify:bootstrap", "base personal"],
            &["check", "--profile", "base personal"],
        ),
        (
            &["dotfiles:apply", "base personal"],
            &["files", "apply", "--profile", "base personal"],
        ),
        (
            &["dotfiles:diff", "devbox managed"],
            &["files", "diff", "--profile", "devbox managed"],
        ),
        (&["agents:sync"], &["agents", "sync"]),
        (&["agents:update"], &["agents", "sync", "--update"]),
        (&["xcode:install"], &["darwin", "apply", "xcode"]),
        (&["xcode:check"], &["darwin", "check", "xcode"]),
        (
            &["audit", "repo", "--format", "json"],
            &["audit", "repo", "--skip-mscp", "--json"],
        ),
        (&["audit", "mscp"], &["audit", "repo"]),
        (&["audit", "host"], &["audit", "host"]),
        (
            &["agents:doctor", "--", "--json"],
            &["agents", "doctor", "--json"],
        ),
        (
            &[
                "agents:doctor",
                "--",
                "--profile",
                "devbox personal",
                "--json",
            ],
            &["agents", "doctor", "--profile", "devbox personal", "--json"],
        ),
    ] {
        let mut entries = vec![include_str!("../entry.sh")];
        if args[0] == "schedule" {
            entries.push(include_str!("../../../dotfiles"));
        }
        for (entrypoint, via_mise) in entries
            .into_iter()
            .flat_map(|entry| [(entry, true), (entry, false)])
        {
            executable(&repo.join("dotfiles"), entrypoint)?;
            let mut command = if via_mise {
                let mut mise = Command::new("mise");
                mise.current_dir(&repo).arg("run").args(task);
                mise
            } else {
                let mut entry = Command::new(repo.join("dotfiles"));
                entry.current_dir(&home).args(args);
                entry
            };
            let mut child = command
                .env_clear()
                .env("HOME", &home)
                .env("PATH", &path)
                .env("MISE_OFFLINE", "1")
                .env("MISE_TRUSTED_CONFIG_PATHS", &repo)
                .stdout(Stdio::piped())
                .spawn()?;
            if child.wait_timeout(Duration::from_secs(10))?.is_none() {
                child.kill()?;
                child.wait()?;
                panic!("{command:?} timed out");
            }
            let out = child.wait_with_output()?;
            assert_eq!(out.status.code(), Some(17), "{command:?}");
            assert_eq!(out.stdout, b"{\"failed\":1}\n");
            let record = home.join("arguments");
            assert_eq!(
                fs::read_to_string(&record)?,
                format!("{}\0{}\0", repo.display(), args.join("\0")),
                "{command:?}"
            );
            fs::remove_file(record)?;
        }
    }
    Ok(())
}

#[test]
#[cfg(target_os = "linux")]
fn mise_recovers_interrupted_native_enrollment_in_both_directions() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = home.join("checkout");
    let bin = home.join("bin");
    let units = home.join(".config/systemd/user");
    let state = home.join(".local/state/dotfiles/updates");
    for dir in [repo.join("bootstrap/native"), bin.clone(), units.clone()] {
        fs::create_dir_all(dir)?;
    }
    for suffix in ["timer", "service"] {
        fs::write(units.join(format!("dotfiles-software-update.{suffix}")), "")?;
    }
    fs::copy("../../mise.toml", repo.join("mise.toml"))?;
    executable(&repo.join("dotfiles"), include_str!("../../../dotfiles"))?;
    // Keep the real scheduler isolated even if the test runner has a user bus.
    fs::write(
        repo.join("bootstrap/native/launch.sh"),
        "PATH=\"$HOME/bin\"; export PATH; exec \"$NATIVE\" \"$@\"\n",
    )?;
    executable(&bin.join("loginctl"), "#!/bin/sh\necho yes\n")?;
    executable(
        &bin.join("systemctl"),
        r#"#!/bin/sh
case "$2" in
  enable|disable) if test -f "$HOME/interrupt"; then exit 17; fi ;;
  show) if test "$4" = NeedDaemonReload; then echo no; fi ;;
esac
exit 0
"#,
    )?;
    let run = |program: &str, args: &[&str]| {
        Command::new(program)
            .current_dir(&repo)
            .args(args)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("NATIVE", env!("CARGO_BIN_EXE_dotfiles"))
            .env("MISE_TRUSTED_CONFIG_PATHS", &repo)
            .env("MISE_OFFLINE", "1")
            .output()
    };
    let pending = state.join("software-update.pending");
    let disabled = state.join("software-update.disabled");
    for action in ["disable", "enable"] {
        fs::write(home.join("interrupt"), "")?;
        let interrupted = run("./dotfiles", &["schedule", action])?;
        assert!(!interrupted.status.success());
        assert_eq!(fs::read_to_string(&pending)?, action);
        fs::remove_file(home.join("interrupt"))?;
        let recovered = run("mise", &["run", &format!("maintenance:{action}")])?;
        assert!(recovered.status.success(), "{recovered:?}");
        assert!(!pending.try_exists()?);
        assert_eq!(disabled.try_exists()?, action == "disable");
    }
    let status = run("./dotfiles", &["schedule", "status"])?;
    assert!(status.status.success(), "{status:?}");
    Ok(())
}

#[test]
#[cfg(target_os = "linux")]
fn obsolete_service_requires_repair_and_explicit_reload_before_resuming() -> io::Result<()> {
    let tmp = tempfile::Builder::new().prefix("old job ").tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = home.join("persistent checkout");
    let units = home.join(".config/systemd/user");
    let bin = home.join("bin");
    for dir in [&units, &bin, &repo.join("bootstrap/native")] {
        fs::create_dir_all(dir)?;
    }
    executable(&repo.join("dotfiles"), include_str!("../entry.sh"))?;
    fs::write(
        repo.join("bootstrap/native/launch.sh"),
        "PATH=\"$HOME/bin\" exec \"$NATIVE\" \"$@\"\n",
    )?;
    let service = units.join("dotfiles-software-update.service");
    fs::write(units.join("dotfiles-software-update.timer"), "[Timer]\n")?;
    fs::write(
        &service,
        format!(
            "ExecStart=\"node\" \"{}/maintenance/run.ts\" software-update -- topgrade\n",
            repo.display()
        ),
    )?;
    executable(&bin.join("loginctl"), "#!/bin/sh\necho yes\n")?;
    executable(
        &bin.join("systemctl"),
        r#"#!/bin/sh
set -eu
case "$2" in
  disable|stop|daemon-reload|enable|start) echo "$*" >> "$HOME/actions" ;;
  show)
    if test "$4" = NeedDaemonReload; then
      if test -f "$HOME/reloaded"; then echo no; else echo yes; fi
    fi ;;
  is-active|is-enabled|list-timers) ;;
  *) exit 99 ;;
esac
if test "$2" = daemon-reload; then : > "$HOME/reloaded"; fi
"#,
    )?;
    let run = |action: &str, code| -> io::Result<String> {
        let out = Command::new(repo.join("dotfiles"))
            .current_dir(&home)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("NATIVE", env!("CARGO_BIN_EXE_dotfiles"))
            .args(["schedule", action])
            .output()?;
        assert_eq!(out.status.code(), Some(code), "{action}: {out:?}");
        Ok(String::from_utf8(out.stderr).unwrap())
    };
    for action in ["status", "enable"] {
        assert!(run(action, 1)?.contains("recover-an-older-schedule"));
    }
    let actions = home.join("actions");
    assert!(!actions.try_exists()?);
    run("disable", 0)?;
    let disabled = home.join(".local/state/dotfiles/updates/software-update.disabled");
    assert!(disabled.is_file());
    fs::write(
        &service,
        format!(
            "ExecStart=\"{}/dotfiles\" software-update -- topgrade\n",
            repo.display()
        ),
    )?;
    let stopped = "--user disable --now dotfiles-software-update.timer\n--user stop dotfiles-software-update.service\n";
    assert_eq!(fs::read_to_string(&actions)?, stopped);
    assert!(disabled.is_file());
    run("enable", 0)?;
    assert_eq!(
        fs::read_to_string(&actions)?,
        format!(
            "{stopped}--user daemon-reload\n--user enable --now dotfiles-software-update.timer\n"
        )
    );
    assert!(!disabled.try_exists()?);
    run("status", 0)?;
    fs::remove_file(home.join("reloaded"))?;
    assert!(run("status", 1)?.contains("daemon-reload"));
    Ok(())
}

#[test]
fn native_doctor_distinguishes_reports_configuration_errors_and_usage() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = home.join("checkout");
    fs::create_dir_all(repo.join("agents"))?;
    fs::write(
        repo.join("agents/layers.json"),
        r#"{"base":{},"workstation":{},"devbox":{},"personal":{}}"#,
    )?;
    let run = |args: &[&str], status| {
        let out = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .env("HOME", &home)
            .env("PATH", home.join("empty"))
            .current_dir(&repo)
            .args(["agents", "doctor", "--json"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(status), "{out:?}");
        out
    };
    let missing = run(&[], 3);
    assert!(missing.stderr.is_empty());
    let error: Value = serde_json::from_slice(&missing.stdout)?;
    assert_eq!(error["failed"], 1);
    assert!(error["error"].is_string());

    fs::create_dir_all(home.join(".config/dotfiles"))?;
    fs::write(home.join(".config/dotfiles/profile"), "base\n")?;
    let ok = run(&["--profile", "base"], 0);
    assert!(ok.stderr.is_empty());
    let report: Value = serde_json::from_slice(&ok.stdout)?;
    assert_eq!(report["profile"], "base");
    assert_eq!(report["failed"], 0);
    assert_eq!(report["unverified"], 2);
    assert!(
        report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| { row["harness"].is_string() && row["check"].is_string() })
    );
    let invalid = run(&["--profile"], 2);
    assert!(invalid.stdout.is_empty());
    assert!(invalid.stderr.starts_with(b"Usage:"));
    fs::write(repo.join("agents/layers.json"), "{")?;
    let malformed = run(&[], 1);
    assert!(malformed.stderr.is_empty());
    assert_eq!(serde_json::from_slice::<Value>(&malformed.stdout)?, error);
    Ok(())
}
