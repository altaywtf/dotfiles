#[test]
fn invalid_action_reports_usage() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dotfiles"))
        .args(["agent", "foo"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Usage: dotfiles agent"));
}

#[cfg(target_os = "linux")]
#[test]
fn reserve_only_after_validation_and_keep_the_marker_on_install_failure() {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::{fs, process::Command};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let config = home.join(".config/mise");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&config)
        .unwrap();
    let path = config.join("config.toml");
    let marker = home.join(".config/dotfiles/profile");
    let bin = home.join("bin");
    fs::create_dir(&bin).unwrap();
    let mise = bin.join("mise");
    fs::write(&mise, "#!/bin/sh\necho mise >> \"$HOME/log\"\nexit 23\n").unwrap();
    fs::set_permissions(mise, fs::Permissions::from_mode(0o755)).unwrap();
    let apply = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .args(args)
            .current_dir("../..")
            .env_clear()
            .env("HOME", home)
            .env("PATH", &bin)
            .output()
            .unwrap()
    };
    fs::write(&path, "invalid toml").unwrap();
    assert_eq!(apply(&["apply", "agent"]).status.code(), Some(1));
    assert!(!marker.exists());
    assert!(!home.join("log").exists());
    fs::remove_file(path).unwrap();
    let failed = apply(&["agent", "apply"]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(failed.stdout.is_empty());
    assert_eq!(fs::read(&marker).unwrap(), b"agent\n");
    assert_eq!(fs::read(home.join("log")).unwrap(), b"mise\n");
    assert_eq!(
        apply(&["apply", "base", "--switch-profile"]).status.code(),
        Some(2)
    );
    assert_eq!(apply(&["apply"]).status.code(), Some(1));
    assert_eq!(fs::read(home.join("log")).unwrap(), b"mise\nmise\n");
    assert_eq!(fs::read(marker).unwrap(), b"agent\n");
    assert!(!home.join(".dotfiles-profile.lock").exists());
}
