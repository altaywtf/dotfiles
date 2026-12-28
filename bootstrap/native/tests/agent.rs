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
    use std::os::unix::fs::DirBuilderExt;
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
    let apply = || {
        Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .args(["agent", "apply"])
            .current_dir("../..")
            .env_clear()
            .env("HOME", home)
            .env("PATH", "")
            .output()
            .unwrap()
    };
    fs::write(&path, "invalid toml").unwrap();
    assert_eq!(apply().status.code(), Some(1));
    assert!(!marker.exists());
    fs::remove_file(path).unwrap();
    let failed = apply();
    assert_eq!(failed.status.code(), Some(1));
    assert!(failed.stdout.is_empty());
    assert_eq!(fs::read(marker).unwrap(), b"agent\n");
    assert!(!home.join(".dotfiles-profile.lock").exists());
}
