#![cfg(feature = "test-chezmoi")]
use dotfiles::Transaction;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

fn entries(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect()
}

fn identity(path: &Path) -> (u64, u32, i64, i64) {
    let info = fs::symlink_metadata(path).unwrap();
    (info.ino(), info.mode(), info.ctime(), info.ctime_nsec())
}

fn backup(path: &Path) -> PathBuf {
    let prefix = format!("{}.backup.", path.file_name().unwrap().to_string_lossy());
    let mut matches = entries(path.parent().unwrap()).into_iter().filter(|p| {
        p.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(&prefix)
    });
    let saved = matches.next().unwrap();
    assert!(matches.next().is_none(), "multiple backups for {path:?}");
    saved
}

#[test]
fn pruning_keeps_the_current_backup_even_with_a_future_timestamp() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home = root.join("home");
    let source = root.join("source");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&source).unwrap();
    fs::write(source.join("dot_zprofile"), "managed").unwrap();
    let mut tx = Transaction::begin(&home, &["plan", "apply", "base"].map(String::from)).unwrap();
    tx.select_initial().unwrap();
    let apply = || tx.apply_managed(&source, false).unwrap();
    let profile = home.join(".zprofile");
    apply();
    assert!(
        !entries(&home)
            .iter()
            .any(|p| p.to_string_lossy().contains(".backup."))
    );

    let old = home.join(".zprofile.backup.20000101000000");
    let future = home.join(".zprofile.backup.29990101000000");
    let directory = home.join(".zprofile.backup.20010101000000");
    let link = home.join(".zprofile.backup.20020101000000");
    let unrelated = home.join("other.backup.20000101000000");
    let suffix = home.join(".zprofile.backup.notatimestamp");
    for file in [&old, &future, &unrelated, &suffix] {
        fs::write(file, "keep unless superseded").unwrap();
    }
    fs::create_dir(&directory).unwrap();
    symlink(&unrelated, &link).unwrap();
    fs::write(&profile, "local edit").unwrap();
    apply();
    for path in [old, future, directory, link] {
        assert_eq!(
            path.symlink_metadata().unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
    }
    for path in [unrelated, suffix.clone()] {
        assert_eq!(fs::read(path).unwrap(), b"keep unless superseded");
    }
    fs::remove_file(suffix).unwrap();
    let saved = backup(&profile);
    let before = identity(&saved);
    apply();
    assert_eq!(backup(&profile), saved);
    assert_eq!(identity(&saved), before);
    assert_eq!(fs::read(&saved).unwrap(), b"local edit");
}

#[test]
fn replacing_a_link_preserves_its_destination_and_one_restorable_link() {
    let source = Path::new("../../chezmoi").canonicalize().unwrap();
    let expected = fs::read(source.join("dot_zprofile")).unwrap();
    for directory in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let home = root.join("home");
        fs::create_dir(&home).unwrap();
        let user = root.join("user");
        let file = if directory {
            fs::create_dir(&user).unwrap();
            user.join("keep")
        } else {
            user.clone()
        };
        fs::write(&file, "local").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let before = (identity(&user), identity(&file));
        let profile = home.join(".zprofile");
        symlink("../user", &profile).unwrap();
        let mut tx =
            Transaction::begin(&home, &["plan", "apply", "base"].map(String::from)).unwrap();
        tx.select_initial().unwrap();
        let apply = || {
            tx.apply_managed(&source, false).unwrap();
            assert!(profile.symlink_metadata().unwrap().is_file());
            assert_eq!(fs::read(&profile).unwrap(), expected);
            assert_eq!((identity(&user), identity(&file)), before);
            assert_eq!(fs::read(&file).unwrap(), b"local");
            let link = backup(&profile);
            assert_eq!(fs::read_link(&link).unwrap(), Path::new("../user"));
            assert_eq!(link.canonicalize().unwrap(), user);
            (identity(&link), link)
        };
        let saved = apply();
        assert_eq!(apply(), saved);
        fs::rename(saved.1, &profile).unwrap();
        assert_eq!(profile.canonicalize().unwrap(), user);
    }
}

#[test]
fn modify_templates_never_import_linked_user_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home = root.join("home");
    fs::create_dir(&home).unwrap();
    let source = Path::new("../../chezmoi").canonicalize().unwrap();
    let mut tx = Transaction::begin(&home, &["plan", "apply", "base"].map(String::from)).unwrap();
    tx.select_initial().unwrap();
    tx.apply_managed(&source, false).unwrap();
    let block =
        "# >>> example (managed) >>>\nexport EXAMPLE_LOCAL=1\n# <<< example (managed) <<<\n";
    let cases = [
        (".zshrc", block),
        (".zshenv", block),
        (".claude/settings.json", r#"{"theme":"example-local"}"#),
    ]
    .map(|(name, text)| {
        let path = home.join(name);
        let clean = fs::read(&path).unwrap();
        let user = root.join(path.file_name().unwrap());
        fs::write(&user, text).unwrap();
        fs::remove_file(&path).unwrap();
        symlink(&user, &path).unwrap();
        let before = identity(&user);
        (path, clean, user, text, before)
    });
    let apply = || {
        tx.apply_managed(&source, false).unwrap();
        cases.each_ref().map(|(path, clean, user, text, before)| {
            assert!(path.symlink_metadata().unwrap().is_file());
            assert_eq!(&fs::read(path).unwrap(), clean, "{path:?}");
            assert_eq!(identity(user), *before);
            assert_eq!(fs::read_to_string(user).unwrap(), *text);
            let link = backup(path);
            assert_eq!(&fs::read_link(&link).unwrap(), user);
            (identity(&link), link)
        })
    };
    let saved = apply();
    assert_eq!(apply(), saved);
    for ((path, _, user, _, _), (_, link)) in cases.into_iter().zip(saved) {
        fs::rename(link, &path).unwrap();
        assert_eq!(fs::read_link(path).unwrap(), user);
    }
}

#[test]
fn retry_after_detaching_a_link_keeps_the_original_backup() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home = root.join("home");
    let source = root.join("source");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&source).unwrap();
    fs::write(source.join("dot_zprofile"), "managed").unwrap();
    let stop = source.join("run_before_stop");
    fs::write(&stop, "#!/bin/sh\nexit 42\n").unwrap();
    let path = home.join(".zprofile");
    let user = root.join("user");
    fs::write(&user, "local").unwrap();
    symlink("../user", &path).unwrap();
    let mut tx = Transaction::begin(&home, &["plan", "apply", "base"].map(String::from)).unwrap();
    tx.select_initial().unwrap();
    assert!(tx.apply_managed(&source, false).is_err());
    assert!(!path.exists() && !path.is_symlink());
    let saved = backup(&path);
    assert_eq!(saved.canonicalize().unwrap(), user);
    fs::remove_file(stop).unwrap();
    tx.apply_managed(&source, false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"managed");
    assert_eq!(backup(&path), saved);
    assert_eq!(fs::read_link(saved).unwrap(), Path::new("../user"));
    assert_eq!(fs::read(user).unwrap(), b"local");
}

#[test]
fn linked_ssh_parent_is_rejected_before_writing_through_it() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home = root.join("home");
    let user = root.join("user");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&user).unwrap();
    let config = user.join("config");
    fs::write(&config, "local").unwrap();
    let ssh = home.join(".ssh");
    symlink(&user, &ssh).unwrap();
    let before = (identity(&ssh), identity(&user), identity(&config));
    let source = Path::new("../../chezmoi").canonicalize().unwrap();
    let mut tx = Transaction::begin(&home, &["plan", "apply", "base"].map(String::from)).unwrap();
    tx.select_initial().unwrap();
    for _ in 0..2 {
        let error = tx.apply_managed(&source, false).unwrap_err();
        assert!(
            error.to_string().contains("refusing linked parent"),
            "{error}"
        );
        assert_eq!((identity(&ssh), identity(&user), identity(&config)), before);
        assert_eq!(entries(&user).as_slice(), std::slice::from_ref(&config));
        assert_eq!(fs::read(&config).unwrap(), b"local");
        assert!(!home.join(".zprofile").exists());
    }
}
