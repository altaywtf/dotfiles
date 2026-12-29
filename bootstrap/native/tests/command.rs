use dotfiles::supervisor;
use rustix::process::{Pid, Signal, kill_process};
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use wait_timeout::ChildExt;

fn cli(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotfiles"));
    command
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin");
    command
}

#[test]
fn missing_update_executable_preserves_the_os_error() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    let missing = home.path().join("missing");
    let expected = Command::new(&missing).spawn().unwrap_err();
    let error = supervisor::run(
        &mut Command::new(&missing),
        home.path(),
        Duration::from_secs(1),
        Duration::ZERO,
    )
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(error.raw_os_error(), expected.raw_os_error());
    assert_eq!(error.to_string(), expected.to_string());
    Ok(())
}

#[test]
fn file_verification_inherits_input_and_the_callers_process_group() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let pins = home.join("chezmoi/.chezmoitemplates");
    fs::create_dir_all(&pins)?;
    fs::write(pins.join("mise.toml"), "[tools]\nchezmoi = \"1.2.3\"\n")?;
    let mise = home.join("mise");
    fs::write(&mise, "#!/bin/sh\necho \"$HOME/renderer\"\n")?;
    fs::set_permissions(mise, fs::Permissions::from_mode(0o755))?;
    let renderer = home.join("renderer");
    fs::write(
        &renderer,
        r#"#!/bin/sh
set -eu
read -r input
test "$input" = "from caller"
exec /bin/ps -o pgid= -p "$$"
"#,
    )?;
    fs::set_permissions(renderer, fs::Permissions::from_mode(0o755))?;
    let input = home.join("input");
    fs::write(&input, "from caller\n")?;
    let output = cli(home)
        .env("PATH", home)
        .stdin(fs::File::open(input)?)
        .args(["files", "verify", "base"])
        .output()?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let group = rustix::process::getpgrp().as_raw_pid();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim_start(),
        format!("{group}\nVerified files for base\n")
    );
    Ok(())
}

#[test]
fn invalid_profile_retains_its_diagnostic_and_usage_status() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    let output = cli(home.path())
        .args(["profile-data", "invalid"])
        .output()?;
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(output.stderr, b"unsupported profile: invalid\n");
    Ok(())
}

#[test]
fn sigterm_finishes_the_update_and_its_child_without_a_diagnostic() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let mut child = cli(home)
        .args([
            "software-update",
            "--",
            "/bin/sh",
            "-c",
            "exec 2>/dev/null; trap 'echo finalized; exit 0' TERM; : > ready; sleep 15; :",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !home.join("ready").exists() {
        if child.wait_timeout(Duration::from_millis(20))?.is_some() || Instant::now() >= deadline {
            let _ = child.kill();
            panic!("worker did not start: {:?}", child.wait_with_output()?);
        }
    }
    kill_process(Pid::from_raw(child.id() as i32).unwrap(), Signal::TERM)?;
    if child.wait_timeout(Duration::from_secs(12))?.is_none() {
        child.kill()?;
        child.wait()?;
        panic!("update did not finish after termination");
    }
    let output = child.wait_with_output()?;
    assert_eq!(output.status.code(), Some(130), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let receipt: serde_json::Value = serde_json::from_slice(&fs::read(
        home.join(".local/state/dotfiles/updates/software-update.json"),
    )?)?;
    assert_eq!(receipt["state"], "finished");
    assert_eq!(receipt["exitCode"], 130);
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    let lines: Vec<_> = stdout.lines().collect();
    assert_eq!(lines.len(), 3, "{stdout}");
    let record = |line: &str| {
        serde_json::from_str::<serde_json::Value>(line.strip_prefix("Update receipt: ").unwrap())
            .unwrap()
    };
    assert_eq!(record(lines[0])["state"], "running");
    assert_eq!(lines[1], "finalized");
    assert_eq!(record(lines[2]), receipt);
    Ok(())
}

#[test]
fn unreadable_renderer_pins_report_the_os_failure() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    let pins = home.path().join("chezmoi/.chezmoitemplates/mise.toml");
    fs::create_dir_all(&pins)?;
    let failure = fs::read_to_string(&pins).unwrap_err();
    let output = cli(home.path())
        .args(["files", "verify", "base"])
        .output()?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty());
    assert_eq!(output.stderr, format!("{failure}\n").as_bytes());
    Ok(())
}
