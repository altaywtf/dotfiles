#![cfg(feature = "test-chezmoi")]
use dotfiles::Transaction;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

#[test]
fn base_files_cli_preserves_chezmoi_bytes_and_modes_including_updater() -> std::io::Result<()> {
    use std::{env, process::Command};
    let temp = tempfile::Builder::new()
        .prefix("writer parity ")
        .tempdir()?;
    let root = temp.path().canonicalize()?;
    let home = root.join("home");
    let bin = root.join("bin");
    let source = Path::new("../../chezmoi").canonicalize()?;
    symlink(&source, root.join("chezmoi"))?;
    fs::create_dir(&bin)?;
    let renderer = env::split_paths(&env::var_os("PATH").unwrap())
        .map(|dir| dir.join("chezmoi"))
        .find(|file| file.is_file())
        .unwrap();
    let mise = bin.join("mise");
    fs::write(&mise, "#!/bin/sh\necho \"$RENDERER\"\n")?;
    fs::set_permissions(mise, fs::Permissions::from_mode(0o755))?;
    let paths = [
        ".zshrc",
        ".zshenv",
        ".claude/settings.json",
        ".config/mise/config.toml",
        ".ssh/config",
        ".config/topgrade.toml",
        #[cfg(target_os = "macos")]
        "Library/LaunchAgents/local.dotfiles.software-update.plist",
        #[cfg(target_os = "linux")]
        ".config/systemd/user/dotfiles-software-update.service",
        #[cfg(target_os = "linux")]
        ".config/systemd/user/dotfiles-software-update.timer",
    ];
    let apply = |native: bool| -> std::io::Result<Vec<_>> {
        for (name, text) in [
            (
                ".zshrc",
                "# >>> mine (managed) >>>\nexport MINE=1\n# <<< mine (managed) <<<\n",
            ),
            (".zshenv", "previous\n"),
            (".ssh/config", "Host example\n"),
            (".claude/settings.json", r#"{"env":{"KEEP":"1"}}"#),
            (
                ".config/dotfiles/claude-settings.json",
                r#"{"model":"local"}"#,
            ),
        ] {
            let path = home.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(&path, text)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        }
        let mut command = Command::new("/bin/sh");
        command
            .current_dir(&root)
            .env_clear()
            .env("HOME", &home)
            .env("RENDERER", &renderer)
            .env(
                "PATH",
                env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap(),
            )
            .args(["-c", "umask 022; exec \"$@\"", "writer"]);
        if native {
            command.args([env!("CARGO_BIN_EXE_dotfiles"), "files", "apply", "base"]);
        } else {
            command.arg(&renderer).arg("--source").arg(&source).arg("--destination").arg(&home)
                .args(["--override-data",r#"{"temporarySource":false,"profile":{"agent":false,"devbox":false,"workstation":false,"managed":false,"personal":false,"personalHost":false,"tailscale":false}}"#, "--force","apply"]);
        }
        let result = command.output()?;
        assert!(result.status.success(), "{result:?}");
        paths
            .iter()
            .map(|name| {
                let path = home.join(name);
                let info = path.symlink_metadata()?;
                assert!(info.is_file() && info.len() > 0, "{name}");
                Ok((info.permissions().mode() & 0o777, fs::read(path)?))
            })
            .collect()
    };
    let reference = apply(false)?;
    fs::rename(&home, root.join("reference"))?;
    let actual = apply(true)?;
    for ((name, expected), observed) in paths.iter().zip(reference).zip(actual) {
        assert_eq!(observed.0, expected.0, "mode: {name}");
        assert!(observed.1 == expected.1, "bytes: {name}");
    }
    Ok(())
}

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
    let error = tx.apply_managed(&source, false).unwrap_err().to_string();
    assert!(
        error.contains("without its") && error.contains("end"),
        "{error}"
    );
    assert_eq!(fs::read_to_string(rc).unwrap(), broken);
    assert_eq!(fs::read(&backups(home, ".zshrc")[0]).unwrap(), b"");
}
