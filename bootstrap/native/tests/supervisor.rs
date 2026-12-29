use dotfiles::supervisor::{Completion, run};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::{fs, io, process::Command, time::Duration};

#[test]
fn timeout_stops_only_the_update_family_and_allows_retry() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if std::env::var_os("DOTFILES_TIMED_WORKER").is_some() {
        let mut child = Command::new("/bin/sh")
            .args([
                "-c",
                "trap '' TERM; echo $$ > worker; exec /bin/sleep 20",
                "private-argument",
            ])
            .process_group(0)
            .spawn()?;
        child.wait()?;
        return Ok(());
    }
    for blocked in [false, true] {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("diagnostics");
        if blocked {
            fs::write(&dir, "blocked")?;
        }
        let mut other = Command::new("/bin/sleep").arg("30").spawn()?;
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.current_dir(tmp.path())
            .env("DOTFILES_TIMED_WORKER", "1")
            .args([
                "--exact",
                "timeout_stops_only_the_update_family_and_allows_retry",
            ]);
        let result = run(
            &mut cmd,
            &dir,
            Duration::from_secs(1),
            Duration::from_millis(100),
        );
        let alive = other.try_wait()?.is_none();
        if alive {
            other.kill()?;
        }
        other.wait()?;
        assert!(alive, "unrelated process was stopped");
        let out = result?;
        assert_eq!(
            (out.status, out.reason, out.survivors),
            (124, Completion::TimedOut, Some(0))
        );
        let worker = tmp.path().join("worker");
        assert_exited(worker.clone())?;
        assert_eq!(out.diagnostics.is_none(), blocked);
        if let Some(path) = out.diagnostics {
            assert_eq!(path.metadata()?.permissions().mode() & 0o777, 0o600);
            let data = fs::read_to_string(path)?;
            for excluded in [
                "private-argument",
                "trap ''",
                "PATH=",
                "DOTFILES_TIMED_WORKER",
            ] {
                assert!(!data.contains(excluded));
            }
            let report: serde_json::Value = serde_json::from_str(&data)?;
            let pid: u32 = fs::read_to_string(worker)?.trim().parse().unwrap();
            assert!(
                report["processes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p["pid"] == pid)
            );
        }
        let next = run(
            &mut Command::new("/usr/bin/true"),
            &dir,
            Duration::from_secs(5),
            Duration::ZERO,
        )?;
        assert_eq!(
            (next.status, next.reason, next.survivors),
            (0, Completion::Exited, Some(0))
        );
        assert!(next.diagnostics.is_none());
    }
    Ok(())
}

#[test]
fn termination_between_commands_uses_default_action() -> io::Result<()> {
    if std::env::var_os("DOTFILES_IDLE_TEST").is_some() {
        run(
            &mut Command::new("/usr/bin/true"),
            std::path::Path::new("unused"),
            Duration::from_secs(5),
            Duration::ZERO,
        )?;
        rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::TERM)?;
        return Ok(());
    }
    let status = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "termination_between_commands_uses_default_action",
        ])
        .env("DOTFILES_IDLE_TEST", "1")
        .status()?;
    assert_eq!(status.signal(), Some(signal_hook::consts::SIGTERM));
    Ok(())
}

#[test]
fn detached_helper_after_normal_exit() -> io::Result<()> {
    if std::env::var_os("DOTFILES_DETACH_ON_EXIT").is_some() {
        let mut helper = Command::new("/bin/sleep")
            .arg("20")
            .process_group(0)
            .spawn()?;
        fs::write("detached", helper.id().to_string())?;
        let _ = helper.try_wait()?;
        std::thread::park_timeout(Duration::from_secs(2));
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .current_dir(tmp.path())
        .args(["--exact", "detached_helper_after_normal_exit"])
        .env("DOTFILES_DETACH_ON_EXIT", "1");
    let out = run(
        &mut command,
        tmp.path(),
        Duration::from_secs(10),
        Duration::from_millis(100),
    )?;
    assert_eq!(out.status, 0);
    assert_exited(tmp.path().join("detached"))
}

#[test]
fn exit_status_and_timeout_cleanup() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("diagnostics");
    let grace = Duration::from_millis(100);
    let out = run(
        Command::new("/bin/sh").args(["-c", "exit 23"]),
        &dir,
        Duration::from_secs(5),
        grace,
    )?;
    assert_eq!(out.status, 23);
    assert_eq!(out.reason, Completion::Exited);
    assert_eq!(out.survivors, Some(0));
    assert!(!dir.exists());
    let mut orphan = Command::new("/bin/sh");
    orphan
        .args(["-c", "sleep 20 & echo $! > child; exit 0"])
        .current_dir(tmp.path());
    let out = run(&mut orphan, &dir, Duration::from_secs(5), grace)?;
    assert_eq!(out.status, 0);
    assert_eq!(out.survivors, Some(0));
    assert_exited(tmp.path().join("child"))?;
    for blocked in [false, true] {
        if blocked {
            fs::remove_dir_all(&dir)?;
            fs::write(&dir, "blocked")?;
        }
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "trap '' TERM; sleep 30 & wait"]);
        let out = run(&mut cmd, &dir, Duration::from_millis(400), grace)?;
        assert_eq!(out.status, 124);
        assert_eq!(out.reason, Completion::TimedOut);
        assert_eq!(out.survivors, Some(0));
        assert_eq!(out.diagnostics.is_none(), blocked);
        if let Some(path) = out.diagnostics {
            let data: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
            assert_eq!(data["timeoutMs"], 400);
            assert!(data["processes"].as_array().unwrap().len() >= 2);
        }
    }
    Ok(())
}

fn assert_exited(file: std::path::PathBuf) -> io::Result<()> {
    let pid = fs::read_to_string(file)?;
    let status = Command::new("/bin/ps")
        .args(["-p", pid.trim(), "-o", "stat="])
        .output()?;
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(
        text.trim().is_empty() || text.trim().starts_with('Z'),
        "{pid} still alive: {text}"
    );
    Ok(())
}

#[test]
fn cancellation_stops_detached_children() -> io::Result<()> {
    if std::env::var_os("DOTFILES_SUPERVISOR_FIXTURE").is_some() {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["--exact", "detached_worker"])
            .env("DOTFILES_WORKER", std::process::id().to_string());
        let outcome = run(
            &mut command,
            std::path::Path::new("unused"),
            Duration::from_secs(15),
            Duration::from_millis(100),
        )?;
        assert_eq!(outcome.status, 130);
        assert_eq!(outcome.reason, Completion::Cancelled);
        assert_eq!(outcome.survivors, Some(0));
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let status = Command::new(std::env::current_exe()?)
        .args(["--exact", "cancellation_stops_detached_children"])
        .current_dir(temp.path())
        .env("DOTFILES_SUPERVISOR_FIXTURE", "1")
        .status()?;
    assert!(status.success());
    assert_exited(temp.path().join("detached"))
}

#[test]
fn detached_worker() -> io::Result<()> {
    let Ok(parent) = std::env::var("DOTFILES_WORKER") else {
        return Ok(());
    };
    assert_eq!(
        parent,
        rustix::process::getppid().unwrap().as_raw_pid().to_string()
    );
    let mut child = Command::new("/bin/sh")
        .process_group(0)
        .args([
            "-c",
            "trap '' TERM; echo $$ > detached; kill -TERM \"$1\"; exec sleep 20",
            "worker",
            &parent,
        ])
        .spawn()?;
    child.wait()?;
    Ok(())
}
