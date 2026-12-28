use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

fn private_file(path: &Path, text: &str) {
    fs::File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

fn inspect(home: &Path, code: i32) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
        .arg("profile")
        .env_clear()
        .env("HOME", home)
        .env("PATH", "")
        .current_dir(home)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(code), "{result:?}");
    if code == 0 {
        assert!(result.stderr.is_empty());
        String::from_utf8(result.stdout).unwrap()
    } else {
        assert!(result.stdout.is_empty());
        String::from_utf8(result.stderr).unwrap()
    }
}

#[test]
fn reads_only_private_regular_markers() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = home.join(".config/dotfiles");
    let marker = dir.join("profile");
    assert!(inspect(home, 3).contains("no recorded profile"));
    assert!(!dir.exists());
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .unwrap();
    private_file(&marker, "base managed\n");
    assert!(inspect(home, 3).contains("corrupt"));
    fs::write(&marker, "devbox personal\r\n").unwrap();
    assert_eq!(inspect(home, 0), "devbox personal\n");
    let other = home.join("other");
    fs::hard_link(&marker, &other).unwrap();
    assert!(inspect(home, 3).contains("unsafe"));
    fs::remove_file(&marker).unwrap();
    symlink(&other, &marker).unwrap();
    assert!(inspect(home, 3).contains("unsafe"));
    fs::remove_file(&marker).unwrap();
    fs::rename(other, &marker).unwrap();
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o666)).unwrap();
    assert!(inspect(home, 3).contains("unsafe"));
}

#[test]
fn unfinished_switch_blocks_both_sides_of_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = home.join(".config/dotfiles");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .unwrap();
    let pending = dir.join("profile.pending");
    let marker = dir.join("profile");
    private_file(&pending, r#"{"from":"base","to":"devbox personal"}"#);
    private_file(&marker, "base");
    for name in ["base", "devbox personal"] {
        fs::write(&marker, name).unwrap();
        assert!(inspect(home, 3).contains("./dotfiles apply devbox --personal --switch-profile"));
    }
    fs::write(&marker, "workstation").unwrap();
    assert!(inspect(home, 3).contains("inconsistent"));
    fs::write(&pending, r#"{"from":"workstation","to":"agent"}"#).unwrap();
    assert!(inspect(home, 3).contains("inconsistent"));
    fs::remove_file(pending).unwrap();
    assert_eq!(inspect(home, 0), "workstation\n");
}
