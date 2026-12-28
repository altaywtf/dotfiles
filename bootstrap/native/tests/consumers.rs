use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{fs, io};
use wait_timeout::ChildExt;

fn executable(path: &Path, script: &str) -> io::Result<()> {
    fs::write(path, script)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[test]
fn mise_and_candidate_preserve_arguments_stdout_and_failure_status() -> io::Result<()> {
    let tmp = tempfile::Builder::new()
        .prefix("consumer tasks ")
        .tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = home.join("checkout");
    for dir in ["bin", "agents", "maintenance", "bootstrap/native"] {
        fs::create_dir_all(repo.join(dir))?;
    }
    fs::copy("../../mise.toml", repo.join("mise.toml"))?;
    executable(&repo.join("dotfiles"), include_str!("../entry.sh"))?;
    // Normalize the current task targets until mise delegates to ./dotfiles.
    executable(&repo.join("bin/node"), "#!/bin/sh\nexec /bin/sh \"$@\"\n")?;
    for (file, command) in [
        ("maintenance/schedule.ts", "schedule"),
        ("agents/doctor.ts", "agents doctor"),
    ] {
        executable(
            &repo.join(file),
            &format!("#!/bin/sh\nexec ./dotfiles {command} \"$@\"\n"),
        )?;
    }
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
        for via_mise in [true, false] {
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
