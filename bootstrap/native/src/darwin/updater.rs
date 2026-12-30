use super::{require, verify};
use crate::checked;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    env, fs,
    io::{self, Error},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

const EXECUTABLE: &str = "Contents/MacOS/dotfiles";
const IDENTITY: &str = r#"identifier "dev.uinaf.dotfiles" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[subject.OU] = "54QY62678F""#;

fn validate(app: &Path) -> io::Result<()> {
    for dir in [
        "",
        "Contents",
        "Contents/MacOS",
        "Contents/Resources",
        "Contents/_CodeSignature",
    ] {
        if !checked(&app.join(dir), true)? {
            return Err(Error::other("Missing updater directory"));
        }
    }
    for file in [
        EXECUTABLE,
        "Contents/Info.plist",
        "Contents/Resources/AppIcon.icns",
        "Contents/CodeResources",
        "Contents/_CodeSignature/CodeResources",
    ] {
        if !checked(&app.join(file), false)? {
            return Err(Error::other("Missing updater file"));
        }
    }
    require(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "-R", IDENTITY])
            .arg(app),
    )
}

fn install(
    home: &Path,
    source: &Path,
    binary: &str,
    validate: impl Fn(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    if !home.is_absolute() {
        return Err(Error::other("Absolute HOME required"));
    }
    let parent = home.join("Library/Application Support/dotfiles");
    fs::create_dir_all(&parent)?;
    if !checked(&parent, true)? {
        return Err(Error::other("Missing updater directory"));
    }
    let app = parent.join("Dotfiles.app");
    let executable = app.join(EXECUTABLE);
    let flags = if checked(&app, true)? {
        validate(&app)?;
        if verify(&executable, binary).is_ok() {
            return Ok(executable);
        }
        RenameFlags::EXCHANGE
    } else {
        RenameFlags::NOREPLACE
    };
    if !checked(source, true)? {
        return Err(Error::other(
            "Missing Dotfiles.app in the installed release",
        ));
    }
    validate(source)?;
    let stage = tempfile::tempdir_in(parent)?;
    let next = stage.path().join("Dotfiles.app");
    require(Command::new("/usr/bin/ditto").arg(source).arg(&next))?;
    validate(&next)?;
    verify(&next.join(EXECUTABLE), binary)?;
    renameat_with(CWD, &next, CWD, &app, flags)?;
    Ok(executable)
}

pub(crate) fn launch(home: &Path, binary: &str, args: &[String]) -> Error {
    let installed = env::current_exe().and_then(|cli| {
        verify(&cli, binary)?;
        install(home, &cli.with_file_name("Dotfiles.app"), binary, validate)
    });
    match installed {
        Ok(executable) => Command::new(executable).args(args).exec(),
        Err(error) => Error::other(format!("Cannot install Dotfiles.app: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::symlink;

    #[test]
    fn upgrades_exchange_complete_bundles_only() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let source = home.path().join("Dotfiles.app");
        fs::create_dir_all(source.join("Contents/MacOS"))?;
        let cli = source.join(EXECUTABLE);
        let deploy = |bytes: &[u8]| {
            let digest = hex::encode(Sha256::digest(bytes));
            install(home.path(), &source, &digest, |path| {
                fs::read(path.join("Contents/Info.plist")).map(drop)
            })
        };
        fs::write(source.join("Contents/Info.plist"), "metadata")?;
        fs::write(&cli, "one")?;
        let target = deploy(b"one")?;
        assert_eq!(fs::read(&target)?, b"one");
        fs::write(&cli, "two")?;
        assert!(deploy(b"wrong").is_err());
        assert_eq!(fs::read(&target)?, b"one");
        assert_eq!(deploy(b"two")?, target);
        assert_eq!(fs::read(&target)?, b"two");
        fs::write(&cli, "one")?;
        assert_eq!(deploy(b"one")?, target);
        assert_eq!(fs::read(&target)?, b"one");
        let app = target.ancestors().nth(3).unwrap();
        fs::remove_dir_all(app)?;
        symlink(&source, app)?;
        assert!(deploy(b"one").is_err());
        assert!(app.is_symlink());
        Ok(())
    }
}
