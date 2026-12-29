use crate::{
    checked,
    transaction::{Lock, store},
};
use rustix::{fs::Mode, process::umask};
use serde::Deserialize;
use std::fs::{self, DirBuilder};
use std::io::{self, Error};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod health;
mod history;
#[cfg(test)]
mod tests;

struct Job {
    dir: PathBuf,
    config: PathBuf,
    archives: PathBuf,
    scheduled: bool,
    report: String,
}

#[derive(Deserialize)]
struct Counts {
    session: u64,
    message: u64,
}

fn output(cmd: &mut Command) -> io::Result<Vec<u8>> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let result = cmd
        .output()
        .map_err(|e| Error::other(format!("{program}: {e}")))?;
    if !result.status.success() {
        return Err(Error::other(format!(
            "{program} failed ({})",
            result.status
        )));
    }
    Ok(result.stdout)
}

fn numbered(name: &str, prefix: &str, suffix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|s| s.strip_suffix(suffix))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn modified(path: &Path) -> io::Result<SystemTime> {
    path.metadata()?.modified()
}

fn today(path: &Path) -> io::Result<bool> {
    let seconds = modified(path)?
        .duration_since(UNIX_EPOCH)
        .map_err(Error::other)?
        .as_secs();
    #[cfg(target_os = "macos")]
    let args = ["-r", &seconds.to_string(), "+%F"];
    #[cfg(not(target_os = "macos"))]
    let args = ["-d", &format!("@{seconds}"), "+%F"];
    Ok(output(Command::new("/bin/date").args(args))?
        == output(Command::new("/bin/date").arg("+%F"))?)
}

fn private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    checked(path, true)?;
    Ok(())
}

fn archive_lock(dir: &Path, sleep: impl FnMut(Duration)) -> io::Result<Lock> {
    Lock::at(dir.join("lock"), Duration::from_secs(60), sleep)
        .map_err(|e| Error::other(format!("Cannot acquire transcript archive lock: {e}")))
}

fn verify(path: &Path) -> io::Result<Counts> {
    #[derive(Deserialize)]
    struct Receipt {
        counts: Counts,
    }
    let Receipt { counts } =
        serde_json::from_slice(&output(Command::new("recall").arg("verify").arg(path))?)?;
    if counts.message == 0 || counts.session == 0 {
        return Err(Error::other("The transcript archive is empty."));
    }
    Ok(counts)
}

#[derive(PartialEq)]
struct Export {
    device: u64,
    inode: u64,
    changed: (i64, i64),
}

impl Export {
    fn inspect(path: &Path) -> io::Result<Self> {
        if !checked(path, false)? {
            return Err(Error::other("Missing Recall export"));
        }
        let meta = fs::symlink_metadata(path)?;
        Ok(Self {
            device: meta.dev(),
            inode: meta.ino(),
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }

    fn verified(path: &Path) -> io::Result<(Self, Counts)> {
        let export = Self::inspect(path)?;
        Ok((export, verify(path)?))
    }
}

impl Job {
    fn restic(&self) -> Command {
        let mut cmd = Command::new("fnox");
        cmd.arg("-c")
            .arg(&self.config)
            .args(["exec", "--", "restic"]);
        cmd
    }

    fn exported(&self) -> io::Result<Vec<PathBuf>> {
        let mut files = vec![];
        if checked(&self.archives, true)? {
            for entry in fs::read_dir(&self.archives)? {
                let entry = entry?;
                if numbered(&entry.file_name().to_string_lossy(), "recall-", ".jsonl")
                    && checked(&entry.path(), false)?
                {
                    files.push(entry.path());
                }
            }
        }
        files.sort();
        Ok(files)
    }

    fn upload(&mut self, latest: &Path, verified_latest: Option<Export>) -> io::Result<()> {
        if !self.config.try_exists()? {
            return Ok(());
        }
        let receipt = self.dir.join("uploaded");
        if checked(&receipt, false)? {
            let uploaded = modified(&receipt)?;
            if uploaded >= modified(latest)? && uploaded >= modified(&self.config)? {
                return Ok(());
            }
        }
        // Restic traverses directory arguments recursively, including files
        // unrelated to Recall. Keep the absolute restore paths, but name only
        // the verified exports, including older generations.
        let files = self.exported()?;
        if files.last().map(PathBuf::as_path) != Some(latest) {
            return Err(Error::other("Recall exports changed before backup; retry"));
        }
        let mut verified = Vec::new();
        for file in &files[..files.len() - 1] {
            verified.push(Export::verified(file)?.0);
        }
        verified.push(match verified_latest {
            Some(export) => export,
            None => Export::verified(latest)?.0,
        });
        let current = files
            .iter()
            .map(|f| Export::inspect(f))
            .collect::<io::Result<Vec<_>>>()?;
        if self.exported()? != files || current != verified {
            return Err(Error::other(
                "Recall exports changed during verification; retry",
            ));
        }
        output(
            self.restic()
                .args(["backup", "--tag", "transcripts"])
                .args(files),
        )?;
        store(&self.dir, "uploaded", b"")?;
        self.report
            .push_str("Uploaded the verified transcript archive.\n");
        Ok(())
    }

    fn archive(&mut self) -> io::Result<()> {
        private_dir(&self.dir)?;
        let _lock = archive_lock(&self.dir, std::thread::sleep)?;
        let pending = self.dir.join("verification-pending");
        if let Some(latest) = self.exported()?.last()
            && self.scheduled
            && today(latest)?
        {
            let verified = if checked(&pending, false)? {
                let (export, _) = Export::verified(latest)?;
                fs::remove_file(pending)?;
                Some(export)
            } else {
                None
            };
            return self.upload(latest, verified);
        }
        output(Command::new("recall").arg("index"))?;
        store(&self.dir, "verification-pending", b"")?;
        output(Command::new("recall").arg("export").arg(&self.archives))?;
        let latest = self
            .exported()?
            .pop()
            .ok_or_else(|| Error::other("recall export wrote no archive."))?;
        let (export, Counts { session, message }) = Export::verified(&latest)?;
        fs::remove_file(pending)?;
        self.report.push_str(&format!(
            "Verified {session} conversations and {message} messages.\n"
        ));
        self.upload(&latest, Some(export))
    }

    fn execute(&mut self, home: &Path, args: &[String]) -> io::Result<()> {
        if args.iter().any(|arg| arg == "--health") {
            return self.health();
        }
        if self.scheduled && !self.dir.join("enabled").try_exists()? {
            return Ok(());
        }
        let old = umask(Mode::from_raw_mode(0o077));
        let result = if args.iter().any(|arg| arg == "--history") {
            self.history(home)
        } else {
            self.archive()
        };
        umask(old);
        result
    }
}

pub fn run(home: &Path, args: &[String]) -> Result<String, (u8, String)> {
    if !home.is_absolute()
        || args
            .iter()
            .any(|s| !matches!(s.as_str(), "--scheduled" | "--history" | "--health"))
    {
        return Err((
            2,
            "usage: dotfiles transcripts [--scheduled] [--history | --health]".into(),
        ));
    }
    let dir = home.join(".local/state/dotfiles/transcripts");
    let mut job = Job {
        config: home.join(".config/fnox/transcripts.toml"),
        archives: dir.join("recall"),
        dir,
        scheduled: args.iter().any(|arg| arg == "--scheduled"),
        report: String::new(),
    };
    job.execute(home, args)
        .map_err(|e| (1, format!("{}{e}", job.report)))?;
    Ok(job.report)
}
