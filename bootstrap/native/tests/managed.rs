#![cfg(feature = "test-chezmoi")]
use dotfiles::Transaction;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

fn backups(home: &Path, name: &str) -> Vec<PathBuf> {
    fs::read_dir(home)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(&format!("{name}.backup."))
        })
        .collect()
}

#[test]
fn edited_empty_and_linked_targets_survive_unattended_apply() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let source = Path::new("../../chezmoi").canonicalize().unwrap();
    let mut tx = Transaction::begin(home, &["plan", "apply", "base"].map(String::from)).unwrap();
    tx.select_initial().unwrap();
    let profile = home.join(".zprofile");
    fs::write(&profile, "local").unwrap();
    let rc = home.join(".zshrc");
    fs::write(&rc, "").unwrap();
    let git = home.join(".gitconfig");
    symlink("missing", &git).unwrap();
    tx.apply_managed(&source, false).unwrap();
    assert_eq!(fs::read(&backups(home, ".zprofile")[0]).unwrap(), b"local");
    assert_eq!(fs::read(&backups(home, ".zshrc")[0]).unwrap(), b"");
    assert_eq!(
        fs::read_link(&backups(home, ".gitconfig")[0]).unwrap(),
        Path::new("missing")
    );
    assert_eq!(
        fs::metadata(home.join(".ssh/config"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(!git.is_symlink());
    fs::write(&profile, "newer").unwrap();
    tx.apply_managed(&source, false).unwrap();
    let saved = backups(home, ".zprofile");
    assert_eq!(saved.len(), 1);
    assert_eq!(fs::read(&saved[0]).unwrap(), b"newer");
    tx.apply_managed(&source, false).unwrap();
    assert_eq!(backups(home, ".zprofile"), saved);
    let broken = "# >>> mine (managed) >>>\nexport MINE=1\n";
    fs::write(&rc, broken).unwrap();
    assert!(tx.apply_managed(&source, false).is_err());
    assert_eq!(fs::read_to_string(rc).unwrap(), broken);
    assert_eq!(fs::read(&backups(home, ".zshrc")[0]).unwrap(), b"");
}
