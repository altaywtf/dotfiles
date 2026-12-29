use serde_json::Value;
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    process::Command,
};

#[test]
fn receipts_survive_failed_updates_and_broken_history() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let state = home.join(".local/state/dotfiles");
    let dir = if cfg!(target_os = "macos") {
        home.join("Library/Logs/dotfiles")
    } else {
        state.join("logs")
    };
    let receipt = state.join("updates/software-update.json");
    let run = |cmd: &str, args: &[&str], expected: i32| -> io::Result<Value> {
        let output = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .current_dir(home)
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .args(["software-update", "--", cmd])
            .args(args)
            .output()?;
        assert_eq!(
            output.status.code(),
            Some(expected),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let data: Value = serde_json::from_slice(&fs::read(&receipt)?)?;
        assert_eq!(data["exitCode"], expected);
        assert_eq!(data["state"], "finished");
        assert_eq!(data["job"], "software-update");
        assert_eq!(receipt.metadata()?.permissions().mode() & 0o777, 0o600);
        Ok(data)
    };
    fs::create_dir_all(&dir)?;
    let log = dir.join("software-update.log");
    let mut live = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)?;
    writeln!(live, "old")?;
    fs::write(dir.join("software-update-2000-01-01.log"), "old")?;
    fs::write(dir.join("other-2000-01-01.log"), "keep")?;
    let failed = run("/bin/sh", &["-c", "exit 23"], 23)?;
    assert_eq!(failed["alert"], "not-configured");
    writeln!(live, "new")?;
    assert_eq!(fs::read_to_string(&log)?, "new\n");
    assert!(!dir.join("software-update-2000-01-01.log").exists());
    assert!(dir.join("other-2000-01-01.log").exists());
    let history = fs::read_dir(&dir)?
        .flatten()
        .find(|f| {
            f.file_name()
                .to_string_lossy()
                .starts_with("software-update-history-")
        })
        .unwrap()
        .path();
    let text = fs::read_to_string(&history)?;
    let rows = text
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["state"], "running");
    assert_eq!(rows[1]["startedAt"], rows[0]["startedAt"]);
    assert_eq!(rows[1], failed);
    assert_eq!(history.metadata()?.permissions().mode() & 0o777, 0o600);
    fs::remove_file(&history)?;
    fs::create_dir(&history)?;
    run("/missing-update-command", &[], 127)?;
    for previous in [
        "invalid",
        r#"{"cleanupComplete":false}"#,
        r#"{"state":"running"}"#,
    ] {
        fs::write(&receipt, previous)?;
        run("/bin/sh", &["-c", "echo once >> attempts"], 0)?;
    }
    fs::remove_file(&receipt)?;
    fs::create_dir(&receipt)?;
    run(
        "/bin/sh",
        &[
            "-c",
            "rmdir .local/state/dotfiles/updates/software-update.json || exit 7; echo once >> attempts",
        ],
        0,
    )?;
    assert_eq!(
        fs::read_to_string(home.join("attempts"))?,
        "once\n".repeat(4)
    );
    let settings = home.join(".config/dotfiles");
    fs::create_dir_all(&settings)?;
    fs::write(settings.join("update-alerts.json"), "invalid")?;
    assert_eq!(run("/usr/bin/true", &[], 0)?["alert"], "failed");
    Ok(())
}
