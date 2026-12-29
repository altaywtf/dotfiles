//! Transitional: run with the pinned Node and frozen checkout dependencies.
use std::{
    fs, io,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::Command,
};

#[test]
#[ignore = "requires bootstrap/install.ts and its checkout dependencies"]
fn maintenance_preserves_logins_and_stops_at_the_first_failed_step() -> io::Result<()> {
    let tmp = tempfile::Builder::new()
        .prefix("profile owner ")
        .tempdir()?;
    let home = tmp.path().canonicalize()?;
    let profile = home.join(".config/dotfiles/profile");
    fs::create_dir_all(profile.parent().unwrap())?;
    fs::write(&profile, "devbox personal\n")?;
    fs::set_permissions(&profile, fs::Permissions::from_mode(0o600))?;
    let step = home.join("record-step");
    fs::write(
        &step,
        r#"#!/bin/sh
set -eu
name=${0##*/}
printf '%s' "$name" >> "$HOME/steps"
for arg do printf '|%s' "$arg" >> "$HOME/steps"; done
echo >> "$HOME/steps"
if test "$name" = apply-dotfiles.ts && test -f "$HOME/fail"; then exit 19; fi
"#,
    )?;
    fs::set_permissions(&step, fs::Permissions::from_mode(0o755))?;
    for file in [
        "homebrew/brew-bundle.ts",
        "bootstrap/darwin/install-openmono.ts",
        "bootstrap/apply-dotfiles.ts",
        "bootstrap/configure-codex.ts",
        "agents/sync.ts",
        "bin/mise",
        "bin/chezmoi",
    ] {
        let path = home.join(file);
        fs::create_dir_all(path.parent().unwrap())?;
        symlink(&step, path)?;
    }
    let node = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("node"))
        .find(|p| p.is_file())
        .expect("put pinned Node on PATH");
    let installer = Path::new("../../bootstrap/install.ts").canonicalize()?;
    let fail = home.join("fail");
    fs::write(&fail, "")?;
    for (explicit, status) in [(true, 19), (true, 0), (false, 0)] {
        let mut command = Command::new(&node);
        command.arg(&installer);
        if explicit {
            command.args(["--profile", "devbox personal"]);
        }
        let out = command
            .arg("--maintenance")
            .current_dir(&home)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", home.join("bin"))
            .env("DOTFILES_INSTALL_REPO_ROOT", &home)
            .output()?;
        assert_eq!(out.status.code(), Some(status), "{out:?}");
        assert_eq!(fs::read(&profile)?, b"devbox personal\n");
        let log = home.join("steps");
        let steps = fs::read_to_string(&log)?;
        assert!(!steps.contains("--retire-auth"));
        let mut expected = vec![];
        if cfg!(target_os = "macos") {
            expected.extend([
                "brew-bundle.ts|--maintenance|devbox personal",
                "install-openmono.ts",
            ]);
        }
        expected.push("apply-dotfiles.ts|--profile|devbox personal");
        if status == 19 {
            fs::remove_file(&fail)?;
        } else {
            let install = format!(
                "mise|exec|--|pnpm|--dir|{}|install|--frozen-lockfile",
                home.display()
            );
            expected.extend([
                "mise|install",
                "mise|run|dotfiles:runtime-packages",
                &install,
                "configure-codex.ts",
                "sync.ts|--profile|devbox personal|--update",
            ]);
            let (before_render, render) = steps.trim_end().rsplit_once('\n').unwrap();
            assert!(render.starts_with("chezmoi|"));
            assert_eq!(before_render, expected.join("\n"));
            fs::remove_file(log)?;
            continue;
        }
        assert_eq!(steps.trim_end(), expected.join("\n"));
        fs::remove_file(log)?;
    }
    Ok(())
}
