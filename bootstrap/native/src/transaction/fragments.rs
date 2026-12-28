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

pub(super) fn directories(
    home: &Path,
    input: Option<&str>,
) -> io::Result<(Option<PathBuf>, Option<PathBuf>)> {
    let setting = home.join(".config/dotfiles/agent-source");
    let previous = if checked(&setting, false)? {
        let path = PathBuf::from(fs::read_to_string(setting)?.trim());
        if path.is_absolute() && !path.to_string_lossy().contains(['\r', '\n']) {
            Some(path)
        } else if input.is_some() {
            None
        } else {
            return Err(Error::other("invalid saved agent source"));
        }
    } else {
        None
    };
    let source = match input {
        Some("~") => Some(home.to_owned()),
        Some(path) if path.starts_with("~/") => Some(home.join(path[2..].trim_start_matches('/'))),
        Some(path) => Some(std::path::absolute(path)?),
        None => previous.clone(),
    };
    if source.as_ref().is_some_and(|root| {
        !root.is_dir()
            || root.to_string_lossy().contains(['\r', '\n'])
            || root.to_string_lossy().trim() != root.to_string_lossy()
    }) {
        return Err(Error::other("agent source must be an existing directory"));
    }
    Ok((previous, source))
}

pub(super) struct Fragments {
    source: Option<PathBuf>,
    files: Vec<PathBuf>,
    remove: Vec<(PathBuf, PathBuf)>,
    create: Vec<(PathBuf, PathBuf)>,
}

pub(super) fn plan(home: &Path, input: Option<&str>) -> io::Result<Fragments> {
    let config = home.join(".config/dotfiles");
    let (previous, source) = directories(home, input)?;
    let mut remove = Vec::new();
    let mut create = Vec::new();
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
                    if let Some(old) = link {
                        remove.push((dest.clone(), old));
                    }
                    create.push((dest, target));
                }
                continue;
            }
            if managed && let Some(old) = link {
                remove.push((dest, old));
                continue;
            }
        }
        if validate(&dest, false)? {
            files.push(dest);
        }
    }
    Ok(Fragments {
        source,
        files,
        remove,
        create,
    })
}

impl Transaction {
    pub fn prepare_fragments(&mut self) -> io::Result<()> {
        self.check()?;
        if self.target == Selection::Agent {
            return Err(Error::other("agent does not install personal sources"));
        }
        let config = self.home.join(".config/dotfiles");
        let Fragments {
            source,
            files,
            remove,
            create,
        } = plan(&self.home, self.source.as_deref())?;
        for file in files {
            if !validate(&file, true)? {
                return Err(Error::other("fragment disappeared during apply"));
            }
        }
        self.select_initial()?;
        self.check()?;
        for (path, old) in remove {
            if fs::read_link(&path)? != old {
                return Err(Error::other("stale fragment changed"));
            }
            fs::remove_file(path)?;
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
        for (path, target) in create {
            symlink(target, path)?;
        }
        Ok(())
    }
}
