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
