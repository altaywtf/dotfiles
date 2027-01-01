use std::{fs, io, os::unix::fs::PermissionsExt, path::Path, process::Command};

#[test]
fn verified_updates_preserve_local_work_and_retry_the_current_launcher() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().canonicalize()?;
    let config = home.join(".config/dotfiles");
    fs::create_dir_all(&config)?;
    fs::write(config.join("profile"), "base\n")?;
    let upstream = home.join("upstream");
    let checkout = home.join("checkout");
    fs::create_dir(&upstream)?;
    let git = |cwd: &Path, args: &[&str]| -> io::Result<()> {
        let out = Command::new("git")
            .current_dir(cwd)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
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
            .output()?;
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    };
    git(&upstream, &["init", "-b", "main"])?;
    let launcher = upstream.join("dotfiles");
    fs::write(&launcher, "#!/bin/sh\nexit 99\n")?;
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755))?;
    git(&upstream, &["add", "."])?;
    git(&upstream, &["commit", "-m", "old"])?;
    git(&home, &["clone", "upstream", "checkout"])?;
    let mise = home.join("mise");
    fs::write(
        &mise,
        r#"#!/bin/sh
set -eu
test "$1" = trust
test "$2" = "$PWD/mise.toml"
test "$(cat policy)" = verified
touch "$HOME/trusted"
"#,
    )?;
    fs::set_permissions(&mise, fs::Permissions::from_mode(0o755))?;
    fs::write(upstream.join("mise.toml"), "")?;
    fs::write(
        &launcher,
        r#"#!/bin/sh
set -eu
if test "$1" = prepare; then exit 0; fi
test "$1" = maintain
test "$GIT_TERMINAL_PROMPT" = 0
test -d .git/dotfiles-converge.lock
test -f "$HOME/trusted"
if test -f "$HOME/fail"; then exit 23; fi
cat policy >> "$HOME/runs"
"#,
    )?;
    for version in ["intermediate", "verified", "unverified"] {
        fs::write(upstream.join("policy"), format!("{version}\n"))?;
        git(&upstream, &["add", "."])?;
        git(&upstream, &["commit", "-m", version])?;
        if version == "verified" {
            git(&upstream, &["branch", "verified"])?;
        }
    }
    let run = |code| -> io::Result<String> {
        let output = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .current_dir(&checkout)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
            .arg("converge")
            .output()?;
        assert_eq!(
            output.status.code(),
            Some(code),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!checkout.join(".git/dotfiles-converge.lock").exists());
        Ok(String::from_utf8(output.stdout).unwrap())
    };
    for path in ["local", ".git/MERGE_HEAD"] {
        fs::write(checkout.join(path), "mine")?;
        assert!(run(0)?.contains("skipped"));
        assert!(!checkout.join("policy").exists());
        fs::remove_file(checkout.join(path))?;
    }
    git(&checkout, &["switch", "--detach"])?;
    assert!(run(0)?.contains("skipped"));
    git(&checkout, &["switch", "main"])?;
    let pending = config.join("profile.pending");
    fs::write(&pending, r#"{"from":"base","to":"base personal"}"#)?;
    run(3)?;
    assert_eq!(fs::read_to_string(checkout.join("policy"))?, "verified\n");
    assert!(home.join("trusted").exists());
    assert!(!home.join("runs").exists());
    fs::remove_file(pending)?;
    fs::write(home.join("fail"), "")?;
    run(23)?;
    assert_eq!(fs::read_to_string(checkout.join("policy"))?, "verified\n");
    fs::remove_file(home.join("fail"))?;
    git(&home, &["clone", "upstream", "agents"])?;
    let agents = home.join("agents");
    fs::write(config.join("agent-source"), agents.to_str().unwrap())?;
    fs::write(upstream.join("policy"), "latest\n")?;
    git(&upstream, &["commit", "-am", "agent update"])?;
    fs::write(agents.join("policy"), "local\n")?;
    run(0)?;
    assert_eq!(fs::read_to_string(agents.join("policy"))?, "local\n");
    git(&agents, &["restore", "policy"])?;
    run(0)?;
    assert_eq!(fs::read_to_string(agents.join("policy"))?, "latest\n");
    assert_eq!(
        fs::read_to_string(home.join("runs"))?,
        "verified\nverified\n"
    );
    git(&checkout, &["merge", "--ff-only", "origin/main"])?;
    assert!(run(0)?.contains("skipped"));
    assert_eq!(
        fs::read_to_string(home.join("runs"))?,
        "verified\nverified\n"
    );
    Ok(())
}
