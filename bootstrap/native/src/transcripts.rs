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
mod scheduled;
#[cfg(test)]
mod tests;
mod uploads;

use uploads::StoredFile;

const USAGE: &str = "usage: dotfiles transcripts [--scheduled] [--history | --health]
       dotfiles transcripts --scheduled --verify
       dotfiles transcripts --enroll [--discover-history]";

enum Operation {
    Archive,
    History,
    Health,
    VerifiedRun,
    Enroll { discover_history: bool },
}

impl Operation {
    fn parse(args: &[String]) -> Option<Self> {
        let mut flags: Vec<_> = args.iter().map(String::as_str).collect();
        flags.sort_unstable();
        flags.dedup();
        match flags.as_slice() {
            [] | ["--scheduled"] => Some(Self::Archive),
            ["--history"] | ["--history", "--scheduled"] => Some(Self::History),
            ["--health"]
            | ["--health", "--scheduled"]
            | ["--health", "--history"]
            | ["--health", "--history", "--scheduled"] => Some(Self::Health),
            ["--scheduled", "--verify"] => Some(Self::VerifiedRun),
            ["--enroll"] => Some(Self::Enroll {
                discover_history: false,
            }),
            ["--discover-history", "--enroll"] => Some(Self::Enroll {
                discover_history: true,
            }),
            _ => None,
        }
    }
}

struct Job {
    dir: PathBuf,
    config: PathBuf,
    archives: PathBuf,
    scheduled: bool,
    verified: bool,
    destination: Option<StoredFile>,
    report: String,
}

#[derive(Deserialize)]
struct Counts {
    session: u64,
    message: u64,
}

fn output(cmd: &mut Command) -> io::Result<Vec<u8>> {
    command_output(cmd, None)
}

// Both streams can contain private paths and credential details. Return only
// a fixed category, never the matching text.
fn reported_failure(stderr: &[u8]) -> Option<&'static str> {
    let stderr = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    [
        (
            "repository is already locked",
            "repository is already locked",
        ),
        (
            "wrong password or no key found",
            "wrong password or no key found",
        ),
        ("no space left on device", "no space left on device"),
        ("disk quota exceeded", "disk quota exceeded"),
        ("permission denied", "permission denied"),
        ("access denied", "access denied"),
        ("accessdenied", "access denied"),
        ("signaturedoesnotmatch", "request signature mismatch"),
        ("signature does not match", "request signature mismatch"),
        (
            "request signature we calculated does not match",
            "request signature mismatch",
        ),
        ("invalidaccesskeyid", "invalid access key id"),
        ("invalid access key id", "invalid access key id"),
        ("expiredtoken", "credentials expired"),
        ("token has expired", "credentials expired"),
        (
            "security token included in the request is invalid",
            "credentials invalid or expired",
        ),
        ("requesttimetooskewed", "clock skew"),
        ("request time too skewed", "clock skew"),
        ("nosuchbucket", "bucket not found"),
        ("no such bucket", "bucket not found"),
        ("nosuchkey", "object not found"),
        ("no such key", "object not found"),
        ("connection refused", "connection refused"),
        ("connection reset by peer", "connection reset by peer"),
        ("i/o timeout", "timeout"),
        ("tls handshake timeout", "timeout"),
        ("context deadline exceeded", "timeout"),
        ("client.timeout exceeded", "timeout"),
        ("s3 request timed out", "timeout"),
        ("timed out", "timeout"),
        ("no such host", "name resolution failed"),
        (
            "temporary failure in name resolution",
            "name resolution failed",
        ),
        ("network is unreachable", "network is unreachable"),
        ("x509: certificate", "certificate verification failed"),
        (
            "at least one source file could not be read",
            "at least one source file could not be read",
        ),
        ("no credentials found in chain", "credentials unavailable"),
        ("failed to load credentials", "credentials unavailable"),
        ("no such file or directory", "file or executable not found"),
        ("executable file not found", "file or executable not found"),
        ("read-only file system", "read-only file system"),
    ]
    .into_iter()
    .find_map(|(needle, label)| stderr.contains(needle).then_some(label))
}

fn command_output(cmd: &mut Command, stage: Option<&str>) -> io::Result<Vec<u8>> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let label = match stage {
        Some(stage) => format!("{stage}: {program}"),
        None => program,
    };
    let result = cmd
        .output()
        .map_err(|e| Error::other(format!("{label}: {e}")))?;
    if !result.status.success() {
        let mut error = format!("{label} failed ({})", result.status);
        if stage.is_some()
            && let Some(hint) = reported_failure(&result.stderr)
        {
            error.push_str(&format!(" (reported: {hint})"));
        }
        return Err(Error::other(error));
    }
    Ok(result.stdout)
}

fn recall(step: &str, paths: &[&Path]) -> io::Result<Vec<u8>> {
    command_output(
        Command::new("recall").arg(step).args(paths),
        Some(&format!("transcript {step}")),
    )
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
    is_today(modified(path)?)
}

fn is_today(date: SystemTime) -> io::Result<bool> {
    let seconds = date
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
    let Receipt { counts } = serde_json::from_slice(&recall("verify", &[path])?)?;
    if counts.message == 0 || counts.session == 0 {
        return Err(Error::other("The transcript archive is empty."));
    }
    Ok(counts)
}

impl Job {
    fn new(home: &Path, scheduled: bool, verified: bool) -> Self {
        let dir = home.join(".local/state/dotfiles/transcripts");
        Self {
            config: home.join(".config/fnox/transcripts.toml"),
            archives: dir.join("recall"),
            dir,
            scheduled,
            verified,
            destination: None,
            report: String::new(),
        }
    }

    /// A verified run must not trust a receipt for another repository. The
    /// change time also catches a replacement with an older modification time.
    fn covers_config(&self, receipt: &Path) -> io::Result<bool> {
        if !self.verified {
            return Ok(true);
        }
        let receipt = fs::symlink_metadata(receipt)?;
        let config = fs::symlink_metadata(&self.config)?;
        Ok((receipt.mtime(), receipt.mtime_nsec()) > (config.ctime(), config.ctime_nsec()))
    }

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

    fn upload(&mut self, latest: &Path, verified_latest: Option<StoredFile>) -> io::Result<()> {
        if !self.config.try_exists()? {
            return Ok(());
        }
        let receipt = self.dir.join(uploads::ARCHIVE.receipt);
        if checked(&receipt, false)? {
            let uploaded = modified(&receipt)?;
            if uploaded >= modified(latest)?
                && uploaded >= modified(&self.config)?
                && self.covers_config(&receipt)?
            {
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
            verified.push(StoredFile::verified(file)?.0);
        }
        verified.push(match verified_latest {
            Some(export) => export,
            None => StoredFile::verified(latest)?.0,
        });
        let current = files
            .iter()
            .map(|file| StoredFile::inspect(file))
            .collect::<io::Result<Vec<_>>>()?;
        if self.exported()? != files || current != verified {
            return Err(Error::other(
                "Recall exports changed during verification; retry",
            ));
        }
        if self.verified && self.confirm_attempt(&uploads::ARCHIVE, Some(&verified))? {
            return Ok(());
        }
        self.backup(&uploads::ARCHIVE, &verified)?;
        self.report
            .push_str("Uploaded the verified transcript archive.\n");
        Ok(())
    }

    fn archive(&mut self) -> io::Result<()> {
        private_dir(&self.dir)?;
        let _lock = archive_lock(&self.dir, std::thread::sleep)?;
        self.check_schedule(false)?;
        let pending = self.dir.join("verification-pending");
        if let Some(latest) = self.exported()?.last()
            && self.scheduled
            && today(latest)?
        {
            let verified = if checked(&pending, false)? {
                let (export, _) = StoredFile::verified(latest)?;
                fs::remove_file(pending)?;
                Some(export)
            } else {
                None
            };
            return self.upload(latest, verified);
        }
        recall("index", &[])?;
        store(&self.dir, "verification-pending", b"")?;
        recall("export", &[&self.archives])?;
        let latest = self
            .exported()?
            .pop()
            .ok_or_else(|| Error::other("recall export wrote no archive."))?;
        let (export, Counts { session, message }) = StoredFile::verified(&latest)?;
        fs::remove_file(pending)?;
        self.report.push_str(&format!(
            "Verified {session} conversations and {message} messages.\n"
        ));
        self.upload(&latest, Some(export))
    }

    fn execute(&mut self, home: &Path, operation: Operation) -> io::Result<()> {
        if self.scheduled
            && matches!(operation, Operation::Archive | Operation::History)
            && !self.dir.join("enabled").try_exists()?
        {
            return Ok(());
        }
        let old = umask(Mode::from_raw_mode(0o077));
        let result = match operation {
            Operation::Archive => self.archive(),
            Operation::History => self.history(home),
            Operation::Health => self.health(),
            Operation::VerifiedRun => self.verified_run(home),
            Operation::Enroll { discover_history } => self.enroll(home, discover_history),
        };
        umask(old);
        result
    }
}

pub fn run(home: &Path, args: &[String]) -> Result<String, (u8, String)> {
    if matches!(args, [flag] if flag == "--help") {
        return Ok(USAGE.to_owned());
    }
    let operation = Operation::parse(args)
        .filter(|_| home.is_absolute())
        .ok_or_else(|| (2, USAGE.to_owned()))?;
    let mut job = Job::new(
        home,
        args.iter().any(|arg| arg == "--scheduled"),
        matches!(operation, Operation::VerifiedRun),
    );
    job.execute(home, operation)
        .map_err(|e| (1, format!("{}{e}", job.report)))?;
    Ok(job.report)
}
