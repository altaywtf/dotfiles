use super::{require, verify};
use crate::checked;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    env, fs,
    io::{self, Error},
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
};

const APP: &str = "dotfiles.app";
const EXECUTABLE: &str = "Contents/MacOS/dotfiles";
const IDENTITY: &str = r#"-R=identifier "dev.uinaf.dotfiles" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[subject.OU] = "54QY62678F""#;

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
            .args(["--verify", "--strict", IDENTITY])
            .arg(app),
    )
}

struct Installed {
    executable: PathBuf,
    lock: fs::File,
}

impl Installed {
    fn command(self) -> Command {
        let mut command = Command::new(self.executable);
        // This supervisor is noninteractive and gives the payload null stdin.
        // Carry the lock through exec on fd 0 without leaking it to Topgrade.
        command.stdin(self.lock);
        command
    }
}

fn install(
    home: &Path,
    source: &Path,
    binary: &str,
    validate: impl Fn(&Path) -> io::Result<()>,
) -> io::Result<Installed> {
    if !home.is_absolute() {
        return Err(Error::other("Absolute HOME required"));
    }
    let parent = home.join("Library/Application Support/dotfiles");
    fs::create_dir_all(&parent)?;
    if !checked(&parent, true)? {
        return Err(Error::other("Missing updater directory"));
    }
    let lock = fs::File::open(&parent)?;
    lock.try_lock().map_err(|error| match error {
        fs::TryLockError::WouldBlock => Error::new(
            io::ErrorKind::WouldBlock,
            "Another checkout is launching the updater",
        ),
        fs::TryLockError::Error(error) => error,
    })?;
    let app = parent.join(APP);
    // On case-insensitive volumes both spellings resolve to the same inode.
    // Check the stored spelling before changing it under the launch lock.
    for entry in fs::read_dir(&parent)? {
        let entry = entry?;
        if entry.file_name() != "Dotfiles.app" {
            continue;
        }
        let old = entry.path();
        if !checked(&old, true)? {
            return Err(Error::other("Missing legacy updater directory"));
        }
        validate(&old)?;
        if checked(&app, true)? {
            let a = fs::symlink_metadata(&old)?;
            let b = fs::symlink_metadata(&app)?;
            if (a.dev(), a.ino()) != (b.dev(), b.ino()) {
                return Err(Error::other("Both Dotfiles.app and dotfiles.app exist"));
            }
            fs::rename(old, &app)?;
        } else {
            renameat_with(CWD, old, CWD, &app, RenameFlags::NOREPLACE)?;
        }
        break;
    }
    let installed = Installed {
        executable: app.join(EXECUTABLE),
        lock,
    };
    let flags = if checked(&app, true)? {
        validate(&app)?;
        if verify(&installed.executable, binary).is_ok() {
            return Ok(installed);
        }
        RenameFlags::EXCHANGE
    } else {
        RenameFlags::NOREPLACE
    };
    if !checked(source, true)? {
        return Err(Error::other(
            "Missing dotfiles.app in the installed release",
        ));
    }
    validate(source)?;
    let stage = tempfile::tempdir_in(parent)?;
    let next = stage.path().join(APP);
    require(Command::new("/usr/bin/ditto").arg(source).arg(&next))?;
    validate(&next)?;
    verify(&next.join(EXECUTABLE), binary)?;
    renameat_with(CWD, &next, CWD, &app, flags)?;
    Ok(installed)
}

pub(crate) fn launch(home: &Path, binary: &str, args: &[String]) -> Error {
    let installed = env::current_exe().and_then(|cli| {
        verify(&cli, binary)?;
        let source = cli
            .ancestors()
            .nth(3)
            .filter(|app| app.ends_with(APP) && cli == app.join(EXECUTABLE))
            .ok_or_else(|| Error::other("Missing dotfiles.app in the installed release"))?;
        install(home, source, binary, validate)
    });
    match installed {
        Ok(app) => app.command().args(args).exec(),
        Err(error) => Error::other(format!("Cannot install dotfiles.app: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{
        os::unix::fs::symlink,
        time::{Duration, Instant},
    };

    #[test]
    fn upgrades_exchange_complete_bundles_only() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let source = home.path().join("dotfiles.app");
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
        let mut first = deploy(b"one")?;
        let target = first.executable.clone();
        assert_eq!(fs::read(&target)?, b"one");
        fs::write(&cli, "two")?;
        // Stand in for the app with a process that signals after exec.
        use std::io::Read;
        first.executable = "/bin/sh".into();
        let mut child = first
            .command()
            .args(["-c", "printf ready; exec /bin/sleep 15"])
            .stdout(std::process::Stdio::piped())
            .spawn()?;
        let mut ready = [0; 5];
        child.stdout.take().unwrap().read_exact(&mut ready)?;
        let blocked = deploy(b"two");
        child.kill()?;
        child.wait()?;
        assert_eq!(&ready, b"ready");
        assert!(matches!(blocked, Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        assert_eq!(fs::read(&target)?, b"one");
        // Parallel test processes can briefly inherit the descriptor before exec.
        // Only allow contention after the child holding the lock has exited.
        let deploy = |bytes: &[u8]| {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match deploy(bytes) {
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    result => return result,
                }
            }
        };
        let app = target.ancestors().nth(3).unwrap();
        let parent = app.parent().unwrap();
        fs::rename(app, parent.join("Dotfiles.app"))?;
        assert!(
            matches!(deploy(b"wrong"), Err(e) if e.to_string().contains("failed SHA-256 verification"))
        );
        assert_eq!(fs::read(&target)?, b"one");
        assert_eq!(deploy(b"two")?.executable, target);
        let names = fs::read_dir(parent)?
            .map(|entry| entry.map(|e| e.file_name()))
            .collect::<io::Result<Vec<_>>>()?;
        assert_eq!(names, ["dotfiles.app"]);
        assert_eq!(fs::read(&target)?, b"two");
        fs::write(&cli, "one")?;
        assert_eq!(deploy(b"one")?.executable, target);
        assert_eq!(fs::read(&target)?, b"one");
        fs::remove_dir_all(app)?;
        symlink(&source, app)?;
        assert!(matches!(deploy(b"one"), Err(e) if e.to_string().contains("unsafe path")));
        assert!(app.is_symlink());
        Ok(())
    }
}
