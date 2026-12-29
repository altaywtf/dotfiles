#![cfg(feature = "test-chezmoi")]

use dotfiles::Transaction;
use std::fs::{self, File, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

fn entries(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = fs::read_dir(dir)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.sort();
    Ok(paths)
}

#[test]
fn only_a_successful_replacement_prunes_the_superseded_config_backups() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let home = root.join("test home");
    let config = home.join(".config/example");
    let source = root.join("source");
    let templates = source.join("dot_config/example");
    fs::create_dir_all(&templates)?;
    fs::create_dir_all(&config)?;
    fs::write(
        templates.join("private_config.tmpl"),
        "personal={{ .profile.personal }} temporary={{ .temporarySource }}",
    )?;
    let target = config.join("config");
    let mut tx = Transaction::begin(
        &home,
        &["plan", "apply", "base", "--personal"].map(String::from),
    )?;
    tx.select_initial()?;
    tx.apply_managed(&source, false)?;
    assert_eq!(entries(&config)?, std::slice::from_ref(&target));
    assert_eq!(fs::read(&target)?, b"personal=true temporary=false");

    let old = config.join("config.backup.20000101000000");
    let future = config.join("config.backup.29990101000000");
    let empty = config.join("config.backup.20010101000000");
    let link = config.join("config.backup.20020101000000");
    for path in [&old, &future] {
        fs::write(path, "previous")?;
    }
    fs::create_dir(&empty)?;
    symlink("config", &link)?;
    let occupied = config.join("config.backup.20030101000000");
    fs::create_dir(&occupied)?;
    fs::write(occupied.join("keep"), "unrelated")?;
    let unrelated = [
        "other.backup.20000101000000",
        "config.backup.2000010100000",
        "config.backup.200001010000000",
        "config.backup.2000010100000x",
    ];
    for name in unrelated {
        fs::write(config.join(name), name)?;
    }
    // Even a source upgrade must leave existing recovery copies alone.
    let before = entries(&config)?;
    tx.apply_managed(&source, true)?;
    assert_eq!(entries(&config)?, before);
    assert_eq!(fs::read(&target)?, b"personal=true temporary=true");

    let local = b"local\0configuration\n";
    fs::write(&target, local)?;
    fs::set_permissions(&target, Permissions::from_mode(0o640))?;
    let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    File::options()
        .write(true)
        .open(&target)?
        .set_modified(modified)?;
    let stop = source.join("run_before_stop");
    fs::write(&stop, "#!/bin/sh\nexit 42\n")?;
    let error = tx.apply_managed(&source, false).unwrap_err();
    assert!(
        error.to_string().contains("chezmoi apply failed"),
        "{error}"
    );
    assert_eq!(fs::read(&target)?, local);
    assert_eq!(fs::read(&old)?, b"previous");
    assert_eq!(fs::read(&future)?, b"previous");
    assert_eq!(fs::read_link(&link)?, Path::new("config"));
    assert!(empty.is_dir());
    let staged = entries(&config)?
        .into_iter()
        .filter(|path| !before.contains(path))
        .collect::<Vec<_>>();
    assert_eq!(staged.len(), 1);
    assert_eq!(fs::read(&staged[0])?, local);

    fs::remove_file(stop)?;
    tx.apply_managed(&source, false)?;
    assert_eq!(fs::read(&target)?, b"personal=true temporary=false");
    for path in [old, future, empty, link, staged[0].clone()] {
        assert_eq!(
            path.symlink_metadata().unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
    for name in unrelated {
        assert_eq!(fs::read_to_string(config.join(name))?, name);
    }
    assert_eq!(fs::read(occupied.join("keep"))?, b"unrelated");
    let after = entries(&config)?;
    let saved = after
        .iter()
        .filter(|path| !before.contains(path))
        .collect::<Vec<_>>();
    assert_eq!(saved.len(), 1);
    let backup = saved[0];
    let suffix = backup
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("config.backup.")
        .unwrap();
    assert_eq!(suffix.len(), 14);
    assert!(suffix.bytes().all(|b| b.is_ascii_digit()));
    let info = backup.symlink_metadata()?;
    assert!(info.is_file());
    assert_eq!(info.mode() & 0o777, 0o640);
    assert_eq!(info.modified()?, modified);
    assert_eq!(fs::read(backup)?, local);
    tx.apply_managed(&source, false)?;
    assert_eq!(entries(&config)?, after);
    assert_eq!(backup.symlink_metadata()?.ino(), info.ino());
    assert_eq!(fs::read(backup)?, local);
    Ok(())
}
