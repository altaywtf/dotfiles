#![cfg(target_os = "macos")]

use std::{fs, io, os::unix::fs::symlink, process::Command};

#[test]
fn checks_are_read_only_and_font_conflicts_survive_apply() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let run = |action: &str, component: &str| {
        Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .env("HOME", home)
            .env("https_proxy", "http://127.0.0.1:1")
            .args(["darwin", action, component])
            .output()
    };
    for item in ["openmono", "browse", "slopwake"] {
        assert_eq!(run("check", item)?.status.code(), Some(1));
    }
    assert_eq!(fs::read_dir(home)?.count(), 0);
    let fonts = home.join("Library/Fonts");
    fs::create_dir_all(&fonts)?;
    let path = fonts.join("OpenMonoNerd-Regular.ttf");
    fs::write(&path, "local")?;
    let result = run("apply", "openmono")?;
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("move it aside"));
    assert_eq!(fs::read_to_string(&path)?, "local");
    fs::remove_file(&path)?;
    symlink("missing", &path)?;
    assert!(!run("apply", "openmono")?.status.success());
    assert_eq!(fs::read_link(path)?, std::path::Path::new("missing"));
    Ok(())
}

#[test]
fn mise_reads_the_desktop_and_spotlight_baselines() -> io::Result<()> {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let status = |baseline: Option<&str>| -> io::Result<String> {
        let mut cmd = Command::new("mise");
        cmd.env_remove("MISE_ENV")
            .env("MISE_TRUSTED_CONFIG_PATHS", &repo)
            .arg("-C")
            .arg(&repo);
        if let Some(name) = baseline {
            cmd.args(["-E", name]);
        }
        let output = cmd
            .args(["bootstrap", "macos", "defaults", "status"])
            .output()?;
        assert!(output.status.success(), "{output:?}");
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("WARN"),
            "{output:?}"
        );
        Ok(String::from_utf8(output.stdout).unwrap())
    };
    assert!(status(None)?.trim().is_empty());
    assert!(
        status(Some("spotlight"))?
            .split_whitespace()
            .any(|word| word == "indexing")
    );
    let desktop = status(Some("desktop"))?;
    for key in [
        "autohide",
        "tilesize",
        "show-recents",
        "persistent-apps",
        "persistent-others",
        "recent-apps",
        "CreateDesktop",
        "HideDesktop",
        "StandardHideWidgets",
        "StageManagerHideWidgets",
    ] {
        assert!(
            desktop.split_whitespace().any(|word| word == key),
            "missing {key}: {desktop}"
        );
    }
    let words = desktop.split_whitespace().collect::<Vec<_>>();
    assert!(words.windows(2).any(|w| w
        == [
            "persistent-apps",
            r#"["/Applications/Helium.app","/Applications/Ghostty.app"]"#
        ]));
    assert!(words.windows(2).any(|w| w == ["show-recents", "false"]));
    Ok(())
}

#[test]
fn rejects_invalid_manual_actions_before_spawning_helpers() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    for args in [
        vec!["check", "power", "--profile", "agent"],
        vec!["check", "power", "--profile", "devbox managed"],
        vec!["check", "power", "--profile", "workstation --personal"],
        vec!["apply", "app-store", "--force"],
        vec!["check", "app-store"],
        vec!["check", "helium", "--skip-running"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .env("HOME", home.path())
            .env("PATH", home.path())
            .arg("darwin")
            .args(&args)
            .output()?;
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
    }
    assert_eq!(fs::read_dir(home.path())?.count(), 0);
    Ok(())
}
