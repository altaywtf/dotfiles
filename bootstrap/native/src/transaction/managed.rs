use super::{Selection, Transaction};
use std::fs::{self, File, FileTimes};
use std::io::{self, Error, ErrorKind};
use std::os::unix::ffi::OsStrExt;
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

impl Source<'_> {
    fn command(&self) -> Command {
        let mut cmd = Command::new("chezmoi");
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

fn backup(path: &Path, link: bool) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| Error::other("missing parent"))?;
    let prefix = format!(
        "{}.backup.",
        path.file_name()
            .and_then(|p| p.to_str())
            .ok_or_else(|| Error::other("invalid target"))?
    );
    let now = OffsetDateTime::now_utc();
    let format = format_description!("[year][month][day][hour][minute][second]");
    let mut previous = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix(&prefix))
            .is_some_and(|suffix| suffix.len() == 14 && suffix.bytes().all(|b| b.is_ascii_digit()))
            && !entry.file_type()?.is_dir()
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
    if path.is_symlink() || link {
        fs::hard_link(path, &dest)?;
        fs::remove_file(path)?;
    } else {
        let mut input = File::open(path)?;
        let info = input.metadata()?;
        let mut tmp = NamedTempFile::new_in(dir)?;
        io::copy(&mut input, &mut tmp)?;
        tmp.as_file()
            .set_times(FileTimes::new().set_modified(info.modified()?))?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(&dest)?;
    }
    File::open(dir)?.sync_all()?;
    for old in previous {
        fs::remove_file(old)?;
    }
    eprintln!("backed up {} -> {}", path.display(), dest.display());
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
        let mut changes = Vec::new();
        for (kind, link) in [("files", false), ("symlinks", true)] {
            for path in context.targets(kind)? {
                if context.differs(&path, link)? {
                    changes.push((path, link));
                }
            }
        }
        self.check()?;
        for (path, link) in changes {
            backup(&path, link)?;
        }
        self.check()?;
        if !context
            .command()
            .args(["--force", "apply"])
            .status()?
            .success()
        {
            return Err(Error::other("chezmoi apply failed"));
        }
        Ok(())
    }
}
