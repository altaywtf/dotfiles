use super::{Failure, Scheduler, checked, fail};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tempfile::TempDir;

fn private(path: &Path) -> Result<(), Failure> {
    if !checked(path, false).map_err(fail)? {
        return Err(fail(format!("missing {}", path.display())));
    }
    let mode = path.metadata().map_err(fail)?.permissions().mode() & 0o777;
    if mode != 0o600 {
        return Err(fail(format!(
            "{} mode is {mode:o}, expected 600",
            path.display()
        )));
    }
    Ok(())
}

fn executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
}

struct Askpass {
    age: PathBuf,
    identity: PathBuf,
    staged: TempDir,
}

impl Scheduler<'_> {
    fn age_root(&self) -> PathBuf {
        #[cfg(test)]
        if let Some(root) = self.bin {
            return root.to_owned();
        }
        PathBuf::from("/")
    }

    fn askpass(&self) -> Result<Option<Askpass>, Failure> {
        if !checked(&self.config, false).map_err(fail)? {
            return Ok(None);
        }
        let config = fs::read_to_string(&self.config).map_err(fail)?;
        let home = self.home.to_str().ok_or_else(|| fail("invalid HOME"))?;
        let setting = |prefix: &str| {
            config.lines().rev().find_map(|line| {
                let raw = line.trim().strip_prefix(prefix)?;
                let value = raw
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .or_else(|| raw.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
                    .unwrap_or(raw);
                Some(PathBuf::from(
                    value.replace("${HOME}", home).replace("$HOME", home),
                ))
            })
        };
        let Some(source) =
            setting("SUDO_AGE_CIPHERTEXT_FILE=").filter(|v| !v.as_os_str().is_empty())
        else {
            return Ok(None);
        };
        private(&self.config)?;
        let configured = setting("SUDO_AGE_IDENTITY_FILE=");
        if configured
            .as_ref()
            .is_some_and(|v| v.as_os_str().is_empty())
        {
            return Err(fail("invalid sudo configuration: empty identity path"));
        }
        let identity = self
            .identity
            .clone()
            .or(configured)
            .unwrap_or_else(|| self.home.join(".config/dotfiles/sudo-age-identity.txt"));
        private(&identity)?;
        private(&source)?;

        let root = self.age_root();
        let age = ["opt/homebrew/bin/age", "usr/local/bin/age", "usr/bin/age"]
            .map(|name| root.join(name))
            .into_iter()
            .find(|path| executable(path))
            .ok_or_else(|| fail("missing age"))?;
        let ciphertext = fs::read_to_string(source).map_err(fail)?;
        if ciphertext.trim().is_empty() {
            return Err(fail("sudo credential is empty"));
        }
        if !self.temporary.is_absolute() || !self.temporary.is_dir() {
            return Err(fail("invalid temporary directory"));
        }
        let staged = tempfile::Builder::new()
            .prefix("dotfiles-sudo.")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&self.temporary)
            .map_err(fail)?;
        // The checkout can be ahead of this release, so use the helper built into it.
        let password = format!("{}\n", ciphertext.trim());
        for (name, contents, mode) in [
            ("password.age", password.as_bytes(), 0o600),
            ("askpass", crate::identity::sudo::SHIM, 0o700),
        ] {
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(mode)
                .open(staged.path().join(name))
                .and_then(|mut file| file.write_all(contents))
                .map_err(fail)?;
        }
        Ok(Some(Askpass {
            age,
            identity,
            staged,
        }))
    }

    pub(super) fn kickstart_daemon(&self) -> Result<(), Failure> {
        let (service, _) = self.daemon()?;
        if self.query("/bin/launchctl", &["print", &service])?.code != Some(0) {
            return Err(fail(
                "enable the scheduler first with ./dotfiles schedule enable",
            ));
        }
        let mut sudo = self.command("/usr/bin/sudo");
        if !executable(Path::new(sudo.get_program())) {
            return Err(fail("missing /usr/bin/sudo"));
        }
        sudo.env_remove("SUDO_PASSWORD_AGE");
        if !self.interactive {
            sudo.stdin(Stdio::null());
        }
        let askpass = self.askpass()?;
        if let Some(helper) = &askpass {
            sudo.args(["-k", "-A", "-p", ""])
                .env("SUDO_ASKPASS", helper.staged.path().join("askpass"))
                .env("SUDO_AGE_BIN", &helper.age)
                .env("SUDO_AGE_IDENTITY_FILE", &helper.identity)
                .env(
                    "SUDO_AGE_CIPHERTEXT_FILE",
                    helper.staged.path().join("password.age"),
                );
        } else if !self.interactive {
            sudo.arg("-n");
        }
        let args = ["/bin/launchctl", "kickstart", &service];
        let status = sudo.arg("--").args(args).status().map_err(fail)?;
        if !status.success() {
            return Err((
                status.code().unwrap_or(1) as u8,
                format!(
                    "the system updater needs an administrator; run: sudo {}",
                    args.join(" ")
                ),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn daemon_identity_precedence_and_staging_permissions() {
    use crate::schedule::tests::{configured_daemon, private};
    let tmp = tempfile::tempdir().unwrap();
    let h = tmp.path();
    let mut s = configured_daemon(h);
    let override_file = private(h, "override", "unused");
    s.identity = Some(override_file.clone());
    let staged = s.askpass().unwrap().unwrap();
    assert_eq!(staged.identity, override_file);
    let directory = staged.staged.path();
    for (path, mode) in [
        (directory.to_owned(), 0o700),
        (directory.join("password.age"), 0o600),
        (directory.join("askpass"), 0o700),
    ] {
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, mode);
    }
    private(
        h,
        "devbox.env",
        "SUDO_AGE_CIPHERTEXT_FILE=$HOME/encrypted fixture\nSUDO_AGE_IDENTITY_FILE=''",
    );
    assert!(s.askpass().is_err());
    s.identity = None;
    private(
        h,
        "devbox.env",
        "SUDO_AGE_CIPHERTEXT_FILE=$HOME/encrypted fixture",
    );
    let default = private(h, ".config/dotfiles/sudo-age-identity.txt", "unused");
    assert_eq!(s.askpass().unwrap().unwrap().identity, default);
    s.temporary = PathBuf::from("relative");
    assert!(s.askpass().is_err());
}
