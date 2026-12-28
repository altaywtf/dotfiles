use super::{Selection, Transaction};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, FileTimes};
use std::io::{self, Error, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use tempfile::NamedTempFile;
use time::{OffsetDateTime, macros::format_description};

struct Source<'a> {
    home: &'a Path,
    source: &'a Path,
    target: Selection,
    temporary: bool,
}

#[derive(Deserialize)]
struct History {
    #[serde(rename = "entryState")]
    entries: HashMap<PathBuf, Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "contentsSHA256")]
    digest: Option<String>,
    mode: Option<u32>,
}

#[derive(PartialEq)]
struct Snapshot(Option<(u64, u64, u64, i64, i64)>);

impl Snapshot {
    fn read(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        match fs::symlink_metadata(path) {
            Ok(m) => Ok(Self(Some((
                m.dev(),
                m.ino(),
                m.len(),
                m.ctime(),
                m.ctime_nsec(),
            )))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self(None)),
            Err(e) => Err(e),
        }
    }

    fn check(&self, path: &Path) -> io::Result<()> {
        if *self != Self::read(path)? {
            return Err(Error::other(format!(
                "{} changed during backup; retry",
                path.display()
            )));
        }
        Ok(())
    }
}

impl History {
    fn unchanged(&self, path: &Path) -> io::Result<bool> {
        let Some(entry) = self.entries.get(path) else {
            return Ok(false);
        };
        let bytes = match (entry.kind.as_str(), path.is_symlink()) {
            ("symlink", true) => fs::read_link(path)?.as_os_str().as_bytes().to_vec(),
            ("file", false)
                if entry.mode == Some(fs::metadata(path)?.permissions().mode() & 0o777) =>
            {
                fs::read(path)?
            }
            _ => return Ok(false),
        };
        Ok(entry
            .digest
            .as_ref()
            .is_some_and(|d| *d == hex::encode(Sha256::digest(bytes))))
    }
}

impl Source<'_> {
    fn command(&self) -> Command {
        let mut cmd = Command::new("chezmoi");
        if std::env::var_os("HOME").as_deref() != Some(self.home.as_os_str()) {
            cmd.env("XDG_CONFIG_HOME", self.home.join(".config"))
                .env("XDG_CACHE_HOME", self.home.join(".cache"))
                .env("XDG_DATA_HOME", self.home.join(".local/share"))
                .env("XDG_STATE_HOME", self.home.join(".local/state"));
        }
        cmd.env("HOME", self.home)
            .arg("--source")
            .arg(self.source)
            .arg("--destination")
            .arg(self.home)
            .arg("--override-data")
            .arg(
                serde_json::json!({"profile":self.target.facts(),"temporarySource":self.temporary})
                    .to_string(),
            );
        cmd
    }

    fn targets(&self, kind: &str) -> io::Result<Vec<PathBuf>> {
        let output = self
            .command()
            .args(["managed", "--include", kind, "--path-style", "absolute"])
            .output()?;
        if !output.status.success() {
            return Err(Error::other("cannot list managed files"));
        }
        let paths = String::from_utf8(output.stdout).map_err(Error::other)?;
        paths
            .lines()
            .map(|s| {
                let path = Path::new(s);
                let relative = path.strip_prefix(self.home).map_err(Error::other)?;
                if relative.as_os_str().is_empty()
                    || !relative
                        .components()
                        .all(|c| matches!(c, Component::Normal(_)))
                {
                    return Err(Error::other("unexpected managed path"));
                }
                let mut dir = self.home.to_owned();
                for part in relative
                    .parent()
                    .ok_or_else(|| Error::other("missing parent"))?
                    .components()
                {
                    dir.push(part);
                    if dir.is_symlink() {
                        return Err(Error::other(format!(
                            "refusing linked parent {}",
                            dir.display()
                        )));
                    }
                }
                Ok(path.to_owned())
            })
            .collect()
    }

    fn differs(&self, path: &Path, link: bool) -> io::Result<bool> {
        let info = match fs::symlink_metadata(path) {
            Ok(info) => info,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        if !info.is_file() && !info.is_symlink() {
            return Err(Error::other(format!(
                "unexpected target type {}",
                path.display()
            )));
        }
        if info.is_symlink() != link {
            return Ok(true);
        }
        let output = self.command().arg("cat").arg(path).output()?;
        if !output.status.success() {
            return Err(Error::other(format!("cannot render {}", path.display())));
        }
        if link {
            Ok(fs::read_link(path)?.as_os_str().as_bytes() != output.stdout.trim_ascii_end())
        } else {
            Ok(fs::read(path)? != output.stdout)
        }
    }
}

fn backup(path: &Path, now: OffsetDateTime) -> io::Result<Vec<PathBuf>> {
    let dir = path
        .parent()
        .ok_or_else(|| Error::other("missing parent"))?;
    let prefix = format!(
        "{}.backup.",
        path.file_name()
            .and_then(|p| p.to_str())
            .ok_or_else(|| Error::other("invalid target"))?
    );
    let format = format_description!("[year][month][day][hour][minute][second]");
    let mut previous = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix(&prefix))
            .is_some_and(|suffix| suffix.len() == 14 && suffix.bytes().all(|b| b.is_ascii_digit()))
        {
            previous.push(entry.path());
        }
    }
    let mut stamp = now;
    let dest = loop {
        let candidate = dir.join(format!(
            "{prefix}{}",
            stamp.format(format).map_err(Error::other)?
        ));
        if !previous.contains(&candidate) {
            break candidate;
        }
        stamp += time::Duration::SECOND;
    };
    if path.is_symlink() {
        symlink(fs::read_link(path)?, &dest)?;
    } else {
        let mut input = File::open(path)?;
        let info = input.metadata()?;
        let mut tmp = NamedTempFile::new_in(dir)?;
        io::copy(&mut input, &mut tmp)?;
        tmp.as_file().set_permissions(fs::Permissions::from_mode(
            info.permissions().mode() & 0o777,
        ))?;
        tmp.as_file()
            .set_times(FileTimes::new().set_modified(info.modified()?))?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(&dest)?;
    }
    File::open(dir)?.sync_all()?;
    eprintln!("backed up {} -> {}", path.display(), dest.display());
    Ok(previous)
}

fn prune(previous: Vec<PathBuf>) -> io::Result<()> {
    for old in previous {
        if fs::symlink_metadata(&old)?.is_dir() {
            match fs::remove_dir(old) {
                Err(e) if e.kind() == ErrorKind::DirectoryNotEmpty => (),
                result => result?,
            }
        } else {
            fs::remove_file(old)?;
        }
    }
    Ok(())
}

impl Transaction {
    pub fn apply_managed(&self, source: &Path, temporary: bool) -> io::Result<()> {
        self.check()?;
        if self.expected.recorded.is_none() || self.target == Selection::Agent {
            return Err(Error::other(
                "managed files require a reserved human account",
            ));
        }
        let context = Source {
            home: &self.home,
            source,
            target: self.target,
            temporary,
        };
        let mut targets = Vec::new();
        let state = context.command().args(["state", "dump"]).output()?;
        if !state.status.success() {
            return Err(Error::other("cannot inspect previous chezmoi state"));
        }
        let history: History = serde_json::from_slice(&state.stdout)?;
        for (kind, link) in [("files", false), ("symlinks", true)] {
            for path in context.targets(kind)? {
                let snapshot = Snapshot::read(&path)?;
                let save = context.differs(&path, link)? && !history.unchanged(&path)?;
                targets.push((path, snapshot, save));
            }
        }
        self.check()?;
        let mut previous = Vec::new();
        for (path, snapshot, save) in &targets {
            if *save {
                snapshot.check(path)?;
                previous.extend(backup(path, OffsetDateTime::now_utc())?);
            }
        }
        self.check()?;
        for (path, snapshot, _) in targets {
            snapshot.check(&path)?;
        }
        if !context
            .command()
            .args(["--force", "apply"])
            .status()?
            .success()
        {
            return Err(Error::other("chezmoi apply failed"));
        }
        self.check()?;
        prune(previous)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_editor_save_invalidates_the_plan() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile");
        let absent = Snapshot::read(&path).unwrap();
        fs::write(&path, "first").unwrap();
        assert!(absent.check(&path).is_err());
        let original = Snapshot::read(&path).unwrap();
        let replacement = dir.path().join("replacement");
        fs::write(&replacement, "later").unwrap();
        fs::rename(replacement, &path).unwrap();
        assert!(original.check(&path).is_err());
    }

    #[test]
    fn staging_keeps_the_live_link_and_skips_occupied_names() {
        let home = tempfile::tempdir().unwrap();
        let link = home.path().join("link");
        symlink("target", &link).unwrap();
        let occupied = home.path().join("link.backup.19700101000000");
        fs::create_dir(&occupied).unwrap();
        let previous = backup(&link, OffsetDateTime::UNIX_EPOCH).unwrap();
        assert!(occupied.is_dir());
        prune(previous).unwrap();
        assert!(!occupied.exists());
        for file in [link, home.path().join("link.backup.19700101000001")] {
            assert_eq!(fs::read_link(file).unwrap(), Path::new("target"));
        }
    }
}
