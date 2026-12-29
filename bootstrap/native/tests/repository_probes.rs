use std::{fs, io, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn executable(path: &Path, script: &str) -> io::Result<()> {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{script}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[test]
fn managed_drift_separates_edits_missing_and_empty_files() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = home.join("checkout");
    let source = repo.join("chezmoi/.chezmoitemplates");
    fs::create_dir_all(&source)?;
    fs::write(source.join("mise.toml"), "[tools]\nchezmoi='2.75.0'\n")?;
    fs::create_dir_all(home.join(".config/dotfiles"))?;
    fs::write(home.join(".config/dotfiles/profile"), "base\n")?;
    executable(
        &home.join("mise"),
        r#"test "$*" = '--no-config which chezmoi --tool chezmoi@2.75.0'
echo "$HOME/chezmoi""#,
    )?;
    executable(
        &home.join("chezmoi"),
        r#"test "$1" = --source && test "$2" = "$PWD/chezmoi" || exit 11
test "$3" = --destination && test "$4" = "$HOME" || exit 12
test "$5" = --override-data
test "$7" = --persistent-state
shift 8
test "$*" = 'status --path-style absolute'
if [ -f "$HOME/fail" ]; then exit 19; fi
/bin/cat "$HOME/status""#,
    )?;
    let check = |status: &str, exit: i32| {
        fs::write(home.join("status"), status).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .current_dir(&repo)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &home)
            .args(["files", "check", "base"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(exit), "{out:?}");
        String::from_utf8(out.stderr).unwrap()
    };
    let h = home.display();
    fs::write(home.join("local edit"), "unchanged")?;
    fs::write(home.join("empty"), "")?;
    assert!(check(&format!("M  {h}/unmanaged\n"), 0).is_empty());
    let edits = format!(" M {h}/local edit\n");
    assert!(check(&edits, 0).contains(&format!(
        "{h}/local edit differs; the next apply overwrites it"
    )));
    let diagnostics = check(&format!("{edits} A {h}/missing\n M {h}/empty\n"), 1);
    for message in [
        format!("missing {h}/missing; run ./dotfiles apply"),
        format!("empty {h}/empty; remove it, then run ./dotfiles apply"),
    ] {
        assert!(diagnostics.contains(&message), "{diagnostics}");
    }
    for invalid in [
        "bad".into(),
        " M /outside".into(),
        format!(" M {h}/../escape"),
    ] {
        assert!(check(&invalid, 1).contains("Unexpected chezmoi status"));
    }
    fs::write(home.join("fail"), "")?;
    assert!(check("", 1).contains("chezmoi status failed"));
    assert_eq!(fs::read_to_string(home.join("local edit"))?, "unchanged");
    assert_eq!(fs::read(home.join("empty"))?, b"");
    assert!(!home.join("missing").try_exists()?);
    Ok(())
}

#[test]
fn unsafe_profile_markers_and_linked_config_are_rejected_before_rendering() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let dir = home.join(".config/dotfiles");
    let marker = dir.join("profile");
    fs::create_dir_all(&dir)?;
    let run = |args: &[&str], code| {
        let out = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .current_dir(&home)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &home)
            .env("DOTFILES_PROFILE", "workstation")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        out
    };
    fs::write(&marker, "devbox personal\n")?;
    assert_eq!(run(&["profile"], 0).stdout, b"devbox personal\n");
    for mode in [0o620, 0o602] {
        fs::set_permissions(&marker, fs::Permissions::from_mode(mode))?;
        let failure = run(&["plan", "apply"], 3);
        assert!(String::from_utf8_lossy(&failure.stderr).contains("unsafe path"));
    }
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o600))?;
    fs::write(&marker, "devbox\nextra\n")?;
    assert!(String::from_utf8_lossy(&run(&["profile"], 3).stderr).contains("corrupt"));
    fs::remove_file(&marker)?;
    symlink(home.join("missing"), &marker)?;
    run(&["profile"], 3);
    fs::remove_file(marker)?;
    fs::remove_dir(&dir)?;
    let external = home.join("external");
    fs::create_dir(&external)?;
    symlink(&external, &dir)?;
    run(&["files", "apply", "devbox"], 3);
    assert_eq!(fs::read_dir(&external)?.count(), 0);
    for action in ["apply", "check", "diff"] {
        run(&["plan", action, "base", "devbox"], 2);
    }
    Ok(())
}

#[cfg(feature = "test-chezmoi")]
#[test]
fn fragment_preview_is_read_only_and_apply_hardens_only_safe_targets() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let dir = home.join(".config/dotfiles");
    let link = dir.join("claude-settings.json");
    fs::create_dir_all(&dir)?;
    let renderer = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|d| d.join("chezmoi"))
        .find(|p| p.is_file())
        .unwrap();
    executable(
        &home.join("mise"),
        r#"test "$1 $2 $3" = '--no-config which chezmoi'
echo "$RENDERER""#,
    )?;
    let run = |action: &str, profile: &str, status| {
        let out = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .current_dir("../..")
            .env_clear()
            .env("HOME", &home)
            .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
            .env("RENDERER", &renderer)
            .env("DOTFILES_TEMPORARY_SOURCE", "1")
            .args(["files", action, "--profile", profile])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(status), "{out:?}");
        String::from_utf8(out.stderr).unwrap()
    };
    let target = home.join("fragment");
    fs::write(&target, "{}")?;
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644))?;
    symlink(&target, &link)?;
    assert!(run("diff", "base", 0).contains("would restrict local agent fragment"));
    assert_eq!(target.metadata()?.permissions().mode() & 0o777, 0o644);
    assert!(!dir.join("profile").try_exists()?);
    assert!(run("apply", "base", 0).contains("restricted local agent fragment"));
    assert_eq!(target.metadata()?.permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read_link(&link)?, target);
    fs::remove_file(&link)?;
    // A second name for the same inode would also be changed by chmod.
    let alias = home.join("alias");
    fs::hard_link(&target, &alias)?;
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644))?;
    for name in ["claude-settings.json", "codex.json", "opencode.json"] {
        let fragment = dir.join(name);
        symlink(&target, &fragment)?;
        for action in ["diff", "apply"] {
            let error = run(action, "base", 1);
            assert!(
                error.contains("must not have multiple hard links"),
                "{error}"
            );
            assert!(error.contains(name), "{error}");
            assert_eq!(alias.metadata()?.permissions().mode() & 0o777, 0o644);
            assert_eq!(fs::read_to_string(&alias)?, "{}");
            assert_eq!(fs::read_link(&fragment)?, target);
        }
        fs::remove_file(fragment)?;
    }
    fs::remove_file(alias)?;
    fs::rename(&target, &link)?;
    for mode in [0o660, 0o602] {
        fs::set_permissions(&link, fs::Permissions::from_mode(mode))?;
        assert!(run("apply", "base", 1).contains("must not grant group or other write access"));
        assert_eq!(link.metadata()?.permissions().mode() & 0o777, mode);
    }
    fs::remove_file(&link)?;
    symlink(&target, &link)?;
    for profile in ["base", "devbox personal"] {
        assert!(run("diff", profile, 1).contains("local agent fragment link is broken"));
    }
    fs::create_dir(&target)?;
    assert!(run("apply", "base", 1).contains("must resolve to a regular file"));
    fs::remove_file(&link)?;
    if !rustix::process::getuid().is_root() {
        symlink("/usr/bin/true", &link)?;
        assert!(run("diff", "base", 1).contains("must be owned by the current user"));
    }
    Ok(())
}
