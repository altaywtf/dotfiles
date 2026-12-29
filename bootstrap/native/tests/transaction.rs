use dotfiles::{Selection, Transaction};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, symlink};
use std::path::Path;
use std::process::Command;

fn begin(home: &Path, args: &str) -> std::io::Result<Transaction> {
    Transaction::begin(
        home,
        &args
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
    )
}

#[test]
fn profile_publication_is_private_even_with_a_permissive_umask() -> std::io::Result<()> {
    // umask is process-wide. Only change it in a fresh copy of this test.
    if std::env::var_os("DOTFILES_UMASK_CHILD").is_none() {
        let status = Command::new(std::env::current_exe()?)
            .env("DOTFILES_UMASK_CHILD", "1")
            .args([
                "--exact",
                "profile_publication_is_private_even_with_a_permissive_umask",
            ])
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    rustix::process::umask(rustix::fs::Mode::empty());
    let tmp = tempfile::tempdir()?;
    let mut tx = begin(tmp.path(), "plan apply base")?;
    tx.select_initial()?;
    let directory = tmp.path().join(".config/dotfiles");
    let profile = directory.join("profile");
    assert_eq!(fs::read(&profile)?, b"base\n");
    assert_eq!(profile.symlink_metadata()?.mode() & 0o777, 0o600);
    assert_eq!(fs::read_dir(directory)?.count(), 1);
    Ok(())
}

#[test]
fn delegation_replaces_a_link_without_writing_through_it() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let mut tx = begin(home, "plan apply base")?;
    tx.select_initial()?;
    let outside = home.join("outside");
    fs::write(&outside, b"keep\n")?;
    let lock = home.join(".dotfiles-profile.lock");
    let step = lock.join("step");
    symlink(&outside, &step)?;
    let id = tx.delegate("apply")?;
    assert!(step.symlink_metadata()?.is_file());
    assert_eq!(fs::read_to_string(step)?, format!("{id}:apply:base"));
    assert_eq!(fs::read(outside)?, b"keep\n");
    assert_eq!(fs::read_dir(lock)?.count(), 2);
    Ok(())
}

#[test]
fn recovery_before_and_after_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = home.join(".config/dotfiles");
    let marker = dir.join("profile");
    let pending = dir.join("profile.pending");
    let lock = home.join(".dotfiles-profile.lock");
    let initial = "plan apply base";
    let switch = "plan apply devbox --personal --switch-profile";
    assert!(begin(home, "plan diff").is_err());
    assert!(!lock.exists());
    let mut install = begin(home, initial).unwrap();
    assert!(begin(home, initial).is_err());
    assert!(install.delegate("apply").is_err());
    install.select_initial().unwrap();
    assert_eq!(fs::metadata(&marker).unwrap().mode() & 0o777, 0o600);
    assert_eq!(fs::read_to_string(&marker).unwrap(), "base\n");
    drop(install);
    for publish in [false, true] {
        let mut tx = begin(home, switch).unwrap();
        assert_eq!(tx.target(), Selection::DevboxPersonal);
        tx.select_initial().unwrap();
        assert_eq!(fs::read_to_string(&marker).unwrap(), "base\n");
        assert!(tx.delegate("sync").is_err());
        let id = tx.delegate("apply").unwrap();
        assert_eq!(
            fs::read_to_string(lock.join("step")).unwrap(),
            format!("{id}:apply:devbox personal")
        );
        if publish {
            tx.publish().unwrap();
        }
        drop(tx);
        assert!(!lock.exists());
        assert!(pending.exists());
        assert!(begin(home, initial).is_err());
        assert!(begin(home, "plan maintain").is_err());
        assert!(begin(home, "plan apply devbox --personal").is_err());
    }
    let mut tx = begin(home, switch).unwrap();
    tx.publish().unwrap();
    let sync = tx.delegate("sync").unwrap();
    assert_eq!(
        fs::read_to_string(lock.join("step")).unwrap(),
        format!("{sync}:sync:devbox personal")
    );
    tx.finish().unwrap();
    assert!(!pending.exists() && !lock.exists());
    assert_eq!(fs::read_to_string(marker).unwrap(), "devbox personal\n");
}

#[test]
fn changed_state_stops_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let mut tx = begin(home, "plan apply base").unwrap();
    tx.select_initial().unwrap();
    let marker = home.join(".config/dotfiles/profile");
    fs::write(&marker, "devbox\n").unwrap();
    assert!(tx.publish().is_err());
    assert!(tx.finish().is_err());
    assert_eq!(fs::read_to_string(marker).unwrap(), "devbox\n");
}

fn seed_lock(lock: &Path, owner: &str) -> std::io::Result<()> {
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(lock)?;
    fs::File::options()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(lock.join("owner.json"))?
        .write_all(owner.as_bytes())
}

#[test]
fn profile_lock_distinguishes_dead_processes_and_reused_pids() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let lock = home.join(".dotfiles-profile.lock");
    let owner = lock.join("owner.json");
    let acquire = || begin(home, "plan apply base");
    let pid = std::process::id();
    let first = acquire()?;
    let metadata: serde_json::Value = serde_json::from_slice(&fs::read(&owner)?)?;
    assert_eq!(metadata["pid"], pid);
    let boot = metadata["bootTime"].as_f64().unwrap();
    assert!(boot.is_finite() && boot > 0.0);
    assert_eq!(acquire().err().unwrap().to_string(), "profile lock is held");
    drop(first);
    assert!(!lock.exists());

    // An unprivileged caller may not signal PID 1. Only ESRCH proves death.
    let owned = serde_json::json!({"pid":1,"bootTime":boot}).to_string();
    seed_lock(&lock, &owned)?;
    assert_eq!(acquire().err().unwrap().to_string(), "profile lock is held");
    assert_eq!(fs::read_to_string(&owner)?, owned);
    for stale in [
        serde_json::json!({"pid":i32::MAX,"bootTime":boot}),
        serde_json::json!({"pid":pid,"bootTime":0}),
    ] {
        seed_lock(&lock, &stale.to_string())?;
        let tx = acquire()?;
        let next: serde_json::Value = serde_json::from_slice(&fs::read(&owner)?)?;
        assert_eq!(next["pid"], pid);
        assert!(next["bootTime"].as_f64().unwrap() > 0.0);
        assert_eq!(fs::read_dir(&lock)?.count(), 1);
        drop(tx);
        assert!(!lock.exists());
    }
    Ok(())
}

#[test]
fn runtime_check_reports_reclaim_and_preserves_the_next_failure() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let lock = home.join(".dotfiles-profile.lock");
    let mut tx = begin(home, "plan apply base")?;
    tx.select_initial()?;
    let check = || {
        Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .current_dir(home)
            .env_clear()
            .env("HOME", home)
            .args(["runtimes", "check"])
            .output()
    };
    let blocked = check()?;
    assert_eq!(blocked.status.code(), Some(3));
    let error = String::from_utf8_lossy(&blocked.stderr);
    assert!(error.contains("profile lock is held"), "{error}");
    assert!(!error.contains("reclaiming stale lock"), "{error}");
    drop(tx);

    seed_lock(&lock, r#"{"pid":2147483647,"bootTime":0}"#)?;
    let failed = check()?;
    assert_eq!(failed.status.code(), Some(1));
    let error = String::from_utf8_lossy(&failed.stderr);
    let (_, after) = error
        .split_once(&format!("reclaiming stale lock: {}", lock.display()))
        .unwrap_or_else(|| panic!("missing reclaim notice: {error}"));
    assert!(
        after.contains("Missing managed mise configuration"),
        "{error}"
    );
    assert!(!lock.exists());
    Ok(())
}

#[test]
fn missing_or_invalid_ownership_never_authorizes_reclaim() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let lock = home.join(".dotfiles-profile.lock");
    let owner = lock.join("owner.json");
    fs::DirBuilder::new().mode(0o700).create(&lock)?;
    assert!(begin(home, "plan apply base").is_err());
    assert!(lock.is_dir() && !owner.exists());
    for invalid in [
        "not json",
        r#"{"pid":"12","bootTime":"later"}"#,
        r#"{"pid":-1,"bootTime":0}"#,
        r#"{"pid":0,"bootTime":0}"#,
    ] {
        seed_lock(&lock, invalid)?;
        assert!(begin(home, "plan apply base").is_err(), "{invalid}");
        assert_eq!(fs::read_to_string(&owner)?, invalid);
    }
    Ok(())
}

#[test]
fn only_a_proven_dead_owner_is_reclaimed() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let lock = home.join(".dotfiles-profile.lock");
    let args = "plan apply base";
    let tx = begin(home, args).unwrap();
    let owner = lock.join("owner.json");
    fs::write(&owner, b"{}").unwrap();
    drop(tx);
    assert!(begin(home, args).is_err());
    fs::write(&owner, br#"{"pid":1,"bootTime":0}"#).unwrap();
    fs::write(lock.join(".tmp-unpublished-step"), b"partial").unwrap();
    drop(begin(home, args).unwrap());
    assert!(!lock.exists());
    drop(begin(home, args).unwrap());
}
