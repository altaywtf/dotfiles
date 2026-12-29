#![cfg(feature = "test-chezmoi")]
use dotfiles::Transaction;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

#[test]
fn failed_managed_query_reports_status_and_stderr_before_writing() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let bin = home.join("bin");
    fs::create_dir(&bin)?;
    for (name, script) in [
        ("mise", r#"echo "$HOME/bin/chezmoi""#),
        (
            "chezmoi",
            r#"
case "$*" in
  *' state dump') echo '{"entryState":{}}';;
  *' managed --include files --path-style absolute')
    echo 'chezmoi: fixture template error' >&2; exit 9;;
  *) echo "$*" >> "$HOME/unexpected"; exit 32;;
esac"#,
        ),
    ] {
        let path = bin.join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{script}\n"))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    fs::write(home.join(".zprofile"), "local")?;
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_dotfiles"))
        .current_dir("../..")
        .env_clear()
        .env("HOME", &home)
        .env("PATH", &bin)
        .args(["files", "apply", "base"])
        .output()?;
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let detail = String::from_utf8(out.stderr).unwrap();
    assert!(
        detail.contains("chezmoi managed failed (exit status: 9): chezmoi: fixture template error"),
        "{detail}"
    );
    assert!(!home.join("unexpected").exists());
    assert_eq!(fs::read(home.join(".zprofile"))?, b"local");
    assert!(backups(&home, ".zprofile").is_empty());
    Ok(())
}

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
fn failed_apply_retains_previous_and_staged_backups() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let source = home.join("source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("dot_zprofile"), "managed").unwrap();
    fs::write(source.join("run_before_stop"), "#!/bin/sh\nexit 42\n").unwrap();
    let previous = home.join(".zprofile.backup.20000101000000");
    fs::write(&previous, "earlier").unwrap();
    fs::write(home.join(".zprofile"), "current").unwrap();
    let mut tx = Transaction::begin(home, &["plan", "apply", "base"].map(String::from)).unwrap();
    tx.select_initial().unwrap();
    assert!(tx.apply_managed(&source, false).is_err());
    assert_eq!(backups(home, ".zprofile").len(), 2);
    assert_eq!(fs::read(previous).unwrap(), b"earlier");
    fs::remove_file(source.join("run_before_stop")).unwrap();
    tx.apply_managed(&source, false).unwrap();
    let saved = backups(home, ".zprofile");
    assert_eq!(saved.len(), 1);
    assert_eq!(fs::read(&saved[0]).unwrap(), b"current");
}

#[test]
fn source_upgrade_preserves_the_last_local_edit() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let source = home.join("source");
    fs::create_dir(&source).unwrap();
    let template = source.join("dot_zprofile");
    let path = home.join(".zprofile");
    fs::write(&template, "first").unwrap();
    fs::write(&path, "mine").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let mut tx = Transaction::begin(home, &["plan", "apply", "base"].map(String::from)).unwrap();
    tx.select_initial().unwrap();
    tx.apply_managed(&source, false).unwrap();
    assert!(home.join(".config/chezmoi/chezmoistate.boltdb").is_file());
    fs::write(&template, "second").unwrap();
    tx.apply_managed(&source, false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"second");
    let saved = backups(home, ".zprofile");
    assert_eq!(saved.len(), 1);
    assert_eq!(fs::read(&saved[0]).unwrap(), b"mine");
    assert_eq!(
        fs::metadata(&saved[0]).unwrap().permissions().mode() & 0o777,
        0o700
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(template, "third").unwrap();
    tx.apply_managed(&source, false).unwrap();
    let saved = backups(home, ".zprofile");
    assert_eq!(fs::read(&saved[0]).unwrap(), b"second");
    assert_eq!(
        fs::metadata(&saved[0]).unwrap().permissions().mode() & 0o777,
        0o700
    );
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
