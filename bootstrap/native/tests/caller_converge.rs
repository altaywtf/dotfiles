//! Exercise the installed convergence command against local Git origins.
use std::{
    fs, io,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use wait_timeout::ChildExt;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("HOME", dir)
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.org",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().into()
}

fn head(dir: &Path) -> String {
    git(dir, &["rev-parse", "HEAD"])
}

fn advance(origin: &Path) -> io::Result<String> {
    fs::write(origin.join("policy"), "second\n")?;
    git(origin, &["commit", "-am", "second"]);
    Ok(head(origin))
}

#[path = "support/script.rs"]
mod script;
use script::executable;

struct Checkout {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
    origin: PathBuf,
}

impl Checkout {
    fn new() -> io::Result<Self> {
        let tmp = tempfile::Builder::new()
            .prefix("scheduled caller ")
            .tempdir()?;
        let home = tmp.path().canonicalize()?;
        let origin = home.join("origin");
        let repo = home.join("checkout");
        fs::create_dir_all(home.join(".config/dotfiles"))?;
        fs::write(home.join(".config/dotfiles/profile"), "devbox personal\n")?;
        fs::create_dir(home.join("bin"))?;
        executable(
            &home.join("bin/mise"),
            r#"#!/bin/sh
set -eu
test "$1" = trust
test "$2" = "$PWD/mise.toml"
test "$GIT_TERMINAL_PROMPT" = 0
echo trust >> "$HOME/actions"
"#,
        )?;
        fs::create_dir_all(origin.join("bootstrap/native"))?;
        fs::write(origin.join("policy"), "first\n")?;
        fs::write(origin.join("mise.toml"), "")?;
        executable(&origin.join("dotfiles"), include_str!("../../../dotfiles"))?;
        fs::write(
            origin.join("bootstrap/native/launch.sh"),
            r#"set -eu
if test "$1" = converge; then exec "$CLI" "$@"; fi
if test "$1" = prepare; then exit 0; fi
test "$#" = 1 && test "$1" = maintain || exit 91
test "$GIT_TERMINAL_PROMPT" = 0
test "$HOMEBREW_NO_INSTALL_CLEANUP" = 1
test "$HOMEBREW_NO_UPGRADE_QUIT_CASKS" = 1
cat .git/dotfiles-converge.lock/owner.json > "$HOME/owner"
if test -f "$HOME/fail"; then exit 23; fi
cat policy >> "$HOME/actions"
if test -f "$HOME/.config/dotfiles/agent-source"; then
    cat "$HOME/.config/dotfiles/claude-settings.json" >> "$HOME/actions"
fi
"#,
        )?;
        git(&origin, &["init", "-b", "main"]);
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-m", "first"]);
        git(&origin, &["branch", "verified"]);
        git(&home, &["clone", "origin", "checkout"]);
        Ok(Self {
            _tmp: tmp,
            home,
            repo,
            origin,
        })
    }

    fn run(&self, code: i32) -> io::Result<String> {
        let owner = self.home.join("owner");
        if owner.try_exists()? {
            fs::remove_file(&owner)?;
        }
        let mut command = Command::new(self.repo.join("dotfiles"));
        command.arg("converge");
        let mut child = command
            .current_dir(&self.home)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", format!("{}/bin:/usr/bin:/bin", self.home.display()))
            .env("CLI", env!("CARGO_BIN_EXE_dotfiles"))
            .env("GIT_ALLOW_PROTOCOL", "file")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let pid = child.id();
        if child.wait_timeout(Duration::from_secs(45))?.is_none() {
            child.kill()?;
            child.wait()?;
            panic!("{command:?} timed out");
        }
        let out = child.wait_with_output()?;
        assert_eq!(out.status.code(), Some(code), "{command:?}: {out:?}");
        assert!(!self.repo.join(".git/dotfiles-converge.lock").try_exists()?);
        assert!(!self.repo.join("node_modules").try_exists()?);
        if owner.try_exists()? {
            let record: serde_json::Value = serde_json::from_slice(&fs::read(owner)?)?;
            assert_eq!(record["pid"], pid);
        }
        Ok(format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }

    fn promote(&self, revision: &str) {
        git(&self.origin, &["branch", "-f", "verified", revision]);
    }
}

fn local_work() -> io::Result<()> {
    for state in [
        "dirty",
        "untracked",
        "branch",
        "detached",
        "ahead",
        "diverged",
        "rebase",
    ] {
        let f = Checkout::new()?;
        if state != "ahead" {
            f.promote(&advance(&f.origin)?);
        }
        let repo = &f.repo;
        let policy = repo.join("policy");
        let notes = repo.join("notes");
        match state {
            "dirty" => fs::write(&policy, "local\n")?,
            "untracked" => fs::write(&notes, "keep\n")?,
            "branch" => {
                git(repo, &["switch", "-c", "feature"]);
            }
            "detached" => {
                git(repo, &["switch", "--detach"]);
            }
            "ahead" | "diverged" => {
                fs::write(&policy, "local\n")?;
                git(repo, &["commit", "-am", "local"]);
            }
            "rebase" => fs::create_dir(repo.join(".git/rebase-merge"))?,
            _ => unreachable!(),
        }
        let before = head(repo);
        let content = fs::read(&policy)?;
        let warning = f.run(0)?;
        assert!(
            warning.contains("convergence skipped"),
            "{state}: {warning}"
        );
        if matches!(state, "ahead" | "diverged") {
            assert!(warning.contains("local commits outside the update branch"));
        }
        assert_eq!(head(repo), before, "{state}");
        assert_eq!(fs::read(policy)?, content, "{state}");
        assert!(!f.home.join("actions").try_exists()?, "{state}");
        if state == "untracked" {
            assert_eq!(fs::read(&notes)?, b"keep\n");
        }
    }
    Ok(())
}

fn promotion_and_recovery() -> io::Result<()> {
    let f = Checkout::new()?;
    let lock = f.repo.join(".git/dotfiles-converge.lock");
    fs::create_dir(&lock)?;
    fs::write(
        lock.join("owner.json"),
        r#"{"pid":2147483647,"bootTime":0}"#,
    )?;
    let original = head(&f.repo);
    let next = advance(&f.origin)?;
    let actions = f.home.join("actions");
    f.run(0)?;
    assert!(f.home.join("owner").is_file());
    assert_eq!(head(&f.repo), original);
    assert_eq!(fs::read_to_string(&actions)?, "trust\nfirst\n");
    f.promote(&next);
    fs::write(f.home.join("fail"), "")?;
    assert!(f.run(23)?.contains("dotfiles maintain failed"));
    assert_eq!(head(&f.repo), next);
    assert_eq!(fs::read_to_string(&actions)?, "trust\nfirst\ntrust\n");
    fs::remove_file(f.home.join("fail"))?;
    for _ in 0..2 {
        assert!(f.run(0)?.contains(&next));
        assert_eq!(head(&f.repo), next);
    }
    let applied = fs::read_to_string(&actions)?;
    assert_eq!(
        applied,
        "trust\nfirst\ntrust\ntrust\nsecond\ntrust\nsecond\n"
    );
    // Simulate an older verified tip. A newer checkout must never roll back or apply.
    f.promote(&original);
    let warning = f.run(0)?;
    assert!(warning.contains("convergence skipped"));
    assert!(warning.contains("local commits outside the update branch"));
    assert_eq!(head(&f.repo), next);
    assert_eq!(fs::read_to_string(actions)?, applied);
    Ok(())
}

#[test]
fn native_convergence_keeps_local_work_and_refuses_rollbacks() -> io::Result<()> {
    local_work()?;
    promotion_and_recovery()
}

#[test]
fn a_launcher_that_cannot_start_leaves_the_previous_one_in_place() -> io::Result<()> {
    let f = Checkout::new()?;
    let original = head(&f.repo);
    let launcher = f.origin.join("bootstrap/native/launch.sh");
    let working = fs::read(&launcher)?;
    let publish = |message: &str| {
        git(&f.origin, &["add", "."]);
        git(&f.origin, &["commit", "-m", message]);
        f.promote("main");
    };
    fs::write(&launcher, "if\n")?;
    publish("broken launcher");
    // Every scheduled run must still start, or nothing could fetch the repair.
    for _ in 0..2 {
        assert!(f.run(2)?.contains("cannot start; returned to"));
        assert_eq!(head(&f.repo), original);
    }
    let entry = f.origin.join("dotfiles");
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o644))?;
    publish("entry point without its executable bit");
    assert!(f.run(1)?.contains("cannot start; returned to"));
    assert_eq!(head(&f.repo), original);
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o755))?;
    fs::write(&launcher, working)?;
    publish("repair");
    f.run(0)?;
    assert_eq!(head(&f.repo), head(&f.origin));
    Ok(())
}

#[test]
fn a_checkout_cloned_from_main_and_reset_to_verified_follows_it() -> io::Result<()> {
    let f = Checkout::new()?;
    let verified = advance(&f.origin)?;
    f.promote(&verified);
    git(&f.origin, &["commit", "--allow-empty", "-m", "untested"]);
    let untested = head(&f.origin);
    fs::remove_dir_all(&f.repo)?;
    git(&f.home, &["clone", "origin", "checkout"]);
    assert_eq!(head(&f.repo), untested);
    assert!(f.run(0)?.contains("convergence skipped"));
    git(&f.repo, &["reset", "--keep", "origin/verified"]);
    for revision in [&verified, &untested] {
        f.promote(revision);
        f.run(0)?;
        assert_eq!(&head(&f.repo), revision);
    }
    Ok(())
}

#[test]
fn saved_profile_and_tracking_must_be_valid_before_maintenance() -> io::Result<()> {
    let f = Checkout::new()?;
    let profile = f.home.join(".config/dotfiles/profile");
    let before = head(&f.repo);
    let next = advance(&f.origin)?;
    f.promote(&next);
    git(&f.repo, &["branch", "--set-upstream-to=origin/verified"]);
    assert!(f.run(1)?.contains("must track origin"));
    assert_eq!(head(&f.repo), before);
    git(&f.repo, &["branch", "--set-upstream-to=origin/main"]);
    fs::remove_file(&profile)?;
    f.run(2)?;
    assert_eq!(head(&f.repo), next);
    assert!(!profile.try_exists()?);
    assert!(!f.home.join("owner").try_exists()?);
    fs::write(&profile, "devbox personal\n")?;
    f.run(0)?;
    assert_eq!(fs::read(profile)?, b"devbox personal\n");
    assert_eq!(fs::read(f.home.join("actions"))?, b"trust\ntrust\nsecond\n");
    Ok(())
}

fn agent_origin(state: &str) -> io::Result<()> {
    let f = Checkout::new()?;
    let rules = Checkout::new()?;
    let config = f.home.join(".config/dotfiles");
    let policy = rules.repo.join("policy");
    symlink(&policy, config.join("claude-settings.json"))?;
    fs::write(
        config.join("agent-source"),
        format!("{}\n", rules.repo.display()),
    )?;
    fs::set_permissions(
        config.join("agent-source"),
        fs::Permissions::from_mode(0o600),
    )?;
    fs::set_permissions(&policy, fs::Permissions::from_mode(0o600))?;
    let before = head(&rules.repo);
    let next = advance(&rules.origin)?;
    let notes = rules.repo.join("notes");
    match state {
        "dirty" => fs::write(&notes, "keep\n")?,
        "unreachable" => fs::rename(&rules.origin, rules.home.join("offline"))?,
        "clean" => (),
        _ => unreachable!(),
    }
    let report = f.run(i32::from(state == "unreachable"))?;
    if state == "dirty" {
        assert!(report.contains("local changes"));
        assert_eq!(fs::read(notes)?, b"keep\n");
    }
    if state == "unreachable" {
        assert!(report.contains("Agent source update failed"), "{report}");
    }
    assert_eq!(
        head(&rules.repo),
        if state == "clean" { next } else { before }
    );
    assert_eq!(
        fs::read_to_string(f.home.join("actions"))?,
        if state == "clean" {
            "trust\nfirst\nsecond\n"
        } else {
            "trust\nfirst\nfirst\n"
        }
    );
    assert_eq!(policy.metadata()?.permissions().mode() & 0o777, 0o600);
    Ok(())
}

#[test]
fn private_source_follows_its_own_default_branch_before_maintenance() -> io::Result<()> {
    agent_origin("clean")?;
    agent_origin("dirty")
}

#[test]
fn unreachable_agent_origin_fails_after_maintenance() -> io::Result<()> {
    agent_origin("unreachable")
}

#[test]
fn missing_verified_never_falls_back_to_main() -> io::Result<()> {
    let f = Checkout::new()?;
    let before = head(&f.repo);
    advance(&f.origin)?;
    git(&f.origin, &["branch", "-D", "verified"]);
    let report = f.run(1)?;
    for text in [
        "git fetch origin/verified failed",
        "retrying in 5s",
        "retrying in 20s",
    ] {
        assert!(report.contains(text), "{report}");
    }
    assert_eq!(head(&f.repo), before);
    assert!(!f.home.join("actions").try_exists()?);
    Ok(())
}

#[test]
fn transient_fetch_recovers_once_and_stays_current() -> io::Result<()> {
    let f = Checkout::new()?;
    let next = advance(&f.origin)?;
    f.promote(&next);
    // Make just the initial fetch use a nonexistent local origin.
    executable(
        &f.home.join("bin/git"),
        r#"#!/bin/sh
if test "$1" = fetch && ! test -f "$HOME/retry"; then
    : > "$HOME/retry"
    exec /usr/bin/git fetch "$HOME/offline"
fi
exec /usr/bin/git "$@"
"#,
    )?;
    let report = f.run(0)?;
    assert!(report.contains("retrying in 5s"));
    assert!(!report.contains("retrying in 20s"));
    assert_eq!(head(&f.repo), next);
    assert_eq!(fs::read(f.repo.join("policy"))?, b"second\n");
    assert!(!f.run(0)?.contains("retrying"));
    assert_eq!(head(&f.repo), next);
    assert_eq!(
        fs::read(f.home.join("actions"))?,
        b"trust\nsecond\ntrust\nsecond\n"
    );
    Ok(())
}
