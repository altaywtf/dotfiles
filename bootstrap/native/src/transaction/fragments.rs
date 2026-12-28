use super::{Selection, Transaction, checked, store};
use rustix::process::getuid;
use std::fs::{self, Permissions};
use std::io::{self, Error, ErrorKind};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

const FRAGMENTS: [&str; 3] = ["claude-settings.json", "codex.json", "opencode.json"];

pub(super) fn validate(path: &Path, restrict: bool) -> io::Result<bool> {
    let info = match fs::metadata(path) {
        Ok(info) => info,
        Err(e) if e.kind() == ErrorKind::NotFound && !path.is_symlink() => return Ok(false),
        Err(e) => return Err(e),
    };
    if !info.is_file()
        || info.nlink() != 1
        || info.uid() != getuid().as_raw()
        || info.mode() & 0o022 != 0
    {
        return Err(Error::other(format!(
            "unsafe local agent fragment: {}",
            path.display()
        )));
    }
    if restrict && info.mode() & 0o077 != 0 {
        fs::set_permissions(path, Permissions::from_mode(info.mode() & 0o700))?;
    }
    Ok(true)
}

fn directory(home: &Path, input: Option<&str>) -> io::Result<Option<PathBuf>> {
    let setting = home.join(".config/dotfiles/agent-source");
    let source = match input {
        Some("~") => home.to_owned(),
        Some(path) if path.starts_with("~/") => home.join(path[2..].trim_start_matches('/')),
        Some(path) => std::path::absolute(path)?,
        None if checked(&setting, false)? => PathBuf::from(fs::read_to_string(setting)?.trim()),
        None => return Ok(None),
    };
    if !source.is_absolute() || source.to_string_lossy().contains(['\r', '\n']) {
        return Err(Error::other("agent source must be an existing directory"));
    }
    Ok(Some(source))
}

enum Change {
    Link(PathBuf, PathBuf),
    Remove(PathBuf),
}

impl Transaction {
    pub fn prepare_fragments(&mut self) -> io::Result<()> {
        self.check()?;
        if self.target == Selection::Agent {
            return Err(Error::other("agent does not install personal sources"));
        }
        let config = self.home.join(".config/dotfiles");
        let previous = directory(&self.home, None)?;
        let source = if self.source.is_some() {
            directory(&self.home, self.source.as_deref())?
        } else {
            previous.clone()
        };
        if source.as_ref().is_some_and(|root| !root.is_dir()) {
            return Err(Error::other("agent source must be an existing directory"));
        }
        let mut changes = Vec::new();
        let mut files = Vec::new();
        for name in FRAGMENTS {
            let dest = config.join(name);
            if let Some(root) = &source {
                let target = root.join("settings").join(name);
                let link = if dest.is_symlink() {
                    Some(fs::read_link(&dest)?)
                } else {
                    None
                };
                let managed = link.as_ref().is_some_and(|path| {
                    path == &target
                        || previous
                            .as_ref()
                            .is_some_and(|old| *path == old.join("settings").join(name))
                });
                if target.try_exists()? && validate(&target, false)? {
                    if !managed && (link.is_some() || dest.try_exists()?) {
                        return Err(Error::other(format!(
                            "refusing to replace local file {}",
                            dest.display()
                        )));
                    }
                    files.push(target.clone());
                    if link.as_ref() != Some(&target) {
                        changes.push(Change::Link(dest, target));
                    }
                    continue;
                }
                if managed {
                    changes.push(Change::Remove(dest));
                    continue;
                }
            }
            if validate(&dest, false)? {
                files.push(dest);
            }
        }
        for file in files {
            if !validate(&file, true)? {
                return Err(Error::other("fragment disappeared during apply"));
            }
        }
        self.select_initial()?;
        self.check()?;
        for change in changes {
            match change {
                Change::Remove(path) if path.is_symlink() => fs::remove_file(path)?,
                Change::Remove(_) => return Err(Error::other("stale fragment changed")),
                Change::Link(path, target) => {
                    if path.is_symlink() {
                        fs::remove_file(&path)?;
                    }
                    symlink(target, path)?;
                }
            }
        }
        if self.source.is_some()
            && let Some(root) = source
        {
            store(
                &config,
                "agent-source",
                format!("{}\n", root.display()).as_bytes(),
            )?;
        }
        Ok(())
    }
}
