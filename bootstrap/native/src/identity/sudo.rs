use crate::checked;
use std::collections::HashMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

type Result<T> = std::result::Result<T, (u8, String)>;
pub(crate) const SHIM: &[u8] = include_bytes!("../../../../identity/sudo-age-askpass.sh");
const USAGE: &str = "identity sudo [--nested] -- COMMAND [ARGS...]";

fn fail(message: &str) -> (u8, String) {
    (1, message.into())
}

fn parse(contents: &str, home: &str) -> HashMap<String, String> {
    contents
        .lines()
        .filter_map(|line| {
            let (key, raw) = line.trim().split_once('=')?;
            if !key.starts_with(|c: char| c.is_ascii_uppercase())
                || !key
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
            {
                return None;
            }
            let value = ['"', '\'']
                .into_iter()
                .find_map(|q| raw.strip_prefix(q)?.strip_suffix(q))
                .unwrap_or(raw);
            Some((
                key.into(),
                value.replace("${HOME}", home).replace("$HOME", home),
            ))
        })
        .collect()
}

fn private(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || !checked(path, false).unwrap_or(false)
        || !path.metadata().is_ok_and(|m| m.mode() & 0o7777 == 0o600)
    {
        return Err(fail(
            "Expected a private sudo file owned by this user with mode 0600",
        ));
    }
    Ok(())
}

fn config_path(home: &Path, override_path: Option<PathBuf>) -> PathBuf {
    override_path
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| home.join(".config/dotfiles/devbox.env"))
}

struct Sudo<'a> {
    home: &'a Path,
    config: PathBuf,
    identity: Option<PathBuf>,
    temporary: PathBuf,
    root: &'a Path,
}

impl<'a> Sudo<'a> {
    fn new(home: &'a Path) -> Self {
        Self {
            home,
            config: config_path(home, env::var_os("DEVBOX_CONFIG").map(PathBuf::from)),
            identity: env::var_os("SUDO_AGE_IDENTITY_FILE")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            temporary: env::temp_dir(),
            root: Path::new("/"),
        }
    }

    fn execute(&self, command: &Path, args: &[&str], nested: bool) -> Result<Option<ExitStatus>> {
        if !self.home.is_absolute() || !self.config.is_absolute() {
            return Err(fail("Absolute HOME and devbox configuration path required"));
        }
        if !checked(&self.config, false).map_err(|_| fail("Unsafe devbox configuration"))? {
            return Ok(None);
        }
        private(&self.config)?;
        let contents = fs::read_to_string(&self.config)
            .map_err(|_| fail("Cannot read devbox configuration"))?;
        let values = parse(
            &contents,
            self.home.to_str().ok_or_else(|| fail("Invalid HOME"))?,
        );
        let Some(source) = values
            .get("SUDO_AGE_CIPHERTEXT_FILE")
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        let key = values.get("SUDO_AGE_IDENTITY_FILE");
        if key.is_some_and(String::is_empty) {
            return Err(fail("Empty sudo identity path"));
        }
        let identity = self
            .identity
            .clone()
            .or_else(|| key.map(PathBuf::from))
            .unwrap_or_else(|| self.home.join(".config/dotfiles/sudo-age-identity.txt"));
        private(&identity)?;
        private(Path::new(source))?;
        let ciphertext =
            fs::read_to_string(source).map_err(|_| fail("Cannot read sudo ciphertext"))?;
        if ciphertext.trim().is_empty() {
            return Err(fail("Empty sudo ciphertext"));
        }
        let age = ["opt/homebrew/bin/age", "usr/local/bin/age", "usr/bin/age"]
            .map(|name| self.root.join(name))
            .into_iter()
            .find(|path| {
                path.metadata()
                    .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
            })
            .ok_or_else(|| fail("Missing age"))?;
        if !self.temporary.is_absolute() {
            return Err(fail("Invalid temporary directory"));
        }
        let staging = || fail("Cannot stage sudo askpass");
        let dir = tempfile::Builder::new()
            .prefix("dotfiles-sudo.")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&self.temporary)
            .map_err(|_| staging())?;
        let write = |name: &str, bytes: &[u8], mode| {
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(mode)
                .open(dir.path().join(name))?
                .write_all(bytes)
        };
        write(
            "password.age",
            format!("{}\n", ciphertext.trim()).as_bytes(),
            0o600,
        )
        .map_err(|_| staging())?;
        write("askpass", SHIM, 0o700).map_err(|_| staging())?;
        symlink(age, dir.path().join("age")).map_err(|_| staging())?;
        symlink(identity, dir.path().join("identity")).map_err(|_| staging())?;
        // The shim finds its siblings even when a nested caller filters the environment.
        let child = |program: &Path| {
            let mut child = Command::new(program);
            for key in [
                "SUDO_PASSWORD_AGE",
                "SUDO_AGE_BIN",
                "SUDO_AGE_IDENTITY_FILE",
                "SUDO_AGE_CIPHERTEXT_FILE",
            ] {
                child.env_remove(key);
            }
            child.env("SUDO_ASKPASS", dir.path().join("askpass"));
            child
        };
        let mut sudo = child(&self.root.join("usr/bin/sudo"));
        sudo.args(["-k", "-A", "-p", ""]);
        if nested {
            let status = sudo
                .arg("-v")
                .status()
                .map_err(|_| fail("Cannot validate sudo"))?;
            if !status.success() {
                return Err((
                    status.code().unwrap_or(1) as u8,
                    "Sudo validation failed".into(),
                ));
            }
            sudo = child(command);
        } else {
            sudo.arg("--").arg(command);
        }
        sudo.args(args)
            .status()
            .map(Some)
            .map_err(|_| fail("Cannot run sudo command"))
    }
}

/// Only an unconfigured account may fall back to non-interactive sudo.
pub(crate) fn configured(home: &Path, command: &Path, args: &[&str]) -> Result<Option<ExitStatus>> {
    Sudo::new(home).execute(command, args, false)
}

pub(super) fn run(home: &Path, options: &[String]) -> Result<String> {
    if matches!(options, [arg] if arg == "-h" || arg == "--help") {
        return Ok(USAGE.into());
    }
    let (nested, options) = match options {
        [flag, rest @ ..] if flag == "--nested" => (true, rest),
        _ => (false, options),
    };
    let [separator, command, args @ ..] = options else {
        return Err((2, USAGE.into()));
    };
    if separator != "--" || command.is_empty() {
        return Err((2, USAGE.into()));
    }
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let status = if nested {
        Sudo::new(home).execute(Path::new(command), &args, true)
    } else {
        configured(home, Path::new(command), &args)
    }?
    .ok_or_else(|| fail("Sudo credentials are not configured"))?;
    if !status.success() {
        return Err((
            status.code().unwrap_or(1) as u8,
            "Sudo command failed".into(),
        ));
    }
    Ok(String::new())
}

#[cfg(test)]
mod tests;
