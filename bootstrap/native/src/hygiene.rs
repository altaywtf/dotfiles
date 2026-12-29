use crate::{
    checked,
    clients::Reply,
    transaction::{Lock, store},
};
use rustix::process::{Pid, Signal, getuid, kill_process_group};
use serde::{Deserialize, Serialize};
use signal_hook::consts::{SIGINT, SIGTERM};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Error, ErrorKind, Read, Seek, SeekFrom, Write},
    os::unix::{
        fs::{DirBuilderExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use time::{OffsetDateTime, macros::format_description};
use wait_timeout::ChildExt;

mod cache;
mod repositories;
#[cfg(test)]
mod tests;

const INTERVAL: i64 = 3 * 86_400_000;
const ROOTS: [&str; 3] = [".codex/worktrees", ".claude/worktrees", "projects"];
const CAP: u64 = 2 * 1024 * 1024;

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct State {
    last_run: i64,
    last_cache: i64,
    candidates: Candidates,
}

type Candidates = BTreeMap<String, Observation>;
#[derive(Deserialize, Serialize)]
struct Observation {
    head: String,
    since: i64,
}

#[derive(Serialize)]
struct Entry {
    target: PathBuf,
    result: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    started_at: String,
    finished_at: String,
    apply: bool,
    repositories: BTreeMap<PathBuf, Vec<Entry>>,
    cache_exit_code: u8,
    logs: Vec<Entry>,
}

impl Entry {
    fn new(target: impl Into<PathBuf>, result: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            result: result.into(),
        }
    }
}

fn stamp(time: OffsetDateTime) -> String {
    time.format(format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    ))
    .expect("UTC timestamp")
}

fn directory(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    checked(path, true)?;
    Ok(())
}

fn read_state(path: &Path, warn: bool) -> io::Result<State> {
    if !checked(path, false)? {
        return Ok(State::default());
    }
    Ok(
        serde_json::from_slice(&fs::read(path)?).unwrap_or_else(|_| {
            if warn { eprintln!(
                "Hygiene state was undecodable and is treated as empty; grace periods restart: {}",
                path.display()
            ); }
            State::default()
        }),
    )
}

struct Runner<'a> {
    home: &'a Path,
    signal: Arc<AtomicUsize>,
}

impl Runner<'_> {
    fn active(&self) -> io::Result<()> {
        if self.signal.load(Ordering::SeqCst) != 0 {
            return Err(Error::new(ErrorKind::Interrupted, "hygiene interrupted"));
        }
        Ok(())
    }

    fn execute(
        &self,
        cwd: &Path,
        name: &str,
        args: &[&str],
        deadline: Instant,
    ) -> io::Result<Reply> {
        let result = self.capture(self.command(cwd, name, args), deadline)?;
        Ok(Reply {
            code: result.status.code(),
            stdout: String::from_utf8(result.stdout).map_err(Error::other)?,
            stderr: String::from_utf8(result.stderr).map_err(Error::other)?,
        })
    }

    fn command(&self, cwd: &Path, name: &str, args: &[&str]) -> Command {
        let mut command = Command::new(name);
        command
            .args(args)
            .current_dir(cwd)
            .env("HOME", self.home)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never");
        if name == "git" {
            command.env("GIT_OPTIONAL_LOCKS", "0");
            for role in ["AUTHOR", "COMMITTER"] {
                for (key, value) in [
                    ("NAME", "dotfiles"),
                    ("EMAIL", "dotfiles@localhost"),
                    ("DATE", "2000-01-01T00:00:00Z"),
                ] {
                    command.env(format!("GIT_{role}_{key}"), value);
                }
            }
        }
        command
    }

    fn capture(&self, mut command: Command, deadline: Instant) -> io::Result<Output> {
        self.active()?;
        if Instant::now() >= deadline {
            return Err(ErrorKind::TimedOut.into());
        }
        let mut stdout = tempfile::tempfile()?;
        let mut stderr = tempfile::tempfile()?;
        let mut child = command
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?)
            .spawn()?;
        let limit = 32 * 1024 * 1024;
        let read = |f: &mut File| -> io::Result<Vec<u8>> {
            f.rewind()?;
            let mut bytes = Vec::new();
            Read::by_ref(f).take(limit + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > limit {
                return Err(Error::other("command output too large"));
            }
            Ok(bytes)
        };
        let mut wait = || -> io::Result<_> {
            loop {
                self.active()?;
                let remaining = deadline
                    .checked_duration_since(Instant::now())
                    .ok_or(ErrorKind::TimedOut)?;
                if let Some(status) =
                    child.wait_timeout(remaining.min(Duration::from_millis(100)))?
                {
                    return Ok(status);
                }
                if stdout.metadata()?.len() > limit || stderr.metadata()?.len() > limit {
                    return Err(Error::other("command output too large"));
                }
            }
        };
        let status = match wait() {
            Ok(status) => status,
            Err(e) => {
                let group = Pid::from_raw(child.id() as i32).expect("child pid");
                let _ = kill_process_group(group, Signal::TERM);
                if !matches!(child.wait_timeout(Duration::from_secs(5)), Ok(Some(_))) {
                    let _ = kill_process_group(group, Signal::KILL);
                    child.wait()?;
                }
                return Err(e);
            }
        };
        Ok(Output {
            status,
            stdout: read(&mut stdout)?,
            stderr: read(&mut stderr)?,
        })
    }
}

fn logs(home: &Path) -> PathBuf {
    home.join(if cfg!(target_os = "macos") {
        "Library/Logs/dotfiles"
    } else {
        ".local/state/dotfiles/logs"
    })
}

fn append(path: &Path) -> io::Result<File> {
    checked(path, false)?;
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
}

fn cap(path: &Path, after_truncate: impl FnOnce()) -> io::Result<Option<String>> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() <= CAP {
        return Ok(None);
    }
    checked(path, false)?;
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    let size = file.metadata()?.len();
    if size <= CAP {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(size - CAP))?;
    let mut tail = vec![0; CAP as usize];
    file.read_exact(&mut tail)?;
    let start = tail
        .iter()
        .position(|&b| b == b'\n')
        .map(|i| i + 1)
        .filter(|&i| i < tail.len())
        .unwrap_or(0);
    file.set_len(0)?;
    after_truncate();
    file.write_all(&tail[start..])?;
    Ok(Some(format!(
        "capped from {size} to {} bytes",
        file.metadata()?.len()
    )))
}

pub(crate) fn expired(name: &str, cutoff: &str) -> bool {
    let Some((date, suffix)) = ["software-update-", "hygiene-"]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .map(|s| s.strip_prefix("history-").unwrap_or(s))
        .and_then(|s| s.strip_suffix(".log"))
        .and_then(|s| s.split_at_checked(10))
    else {
        return false;
    };
    date < cutoff
        && date.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 4 | 7) {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
        && (suffix.is_empty()
            || suffix
                .strip_prefix('T')
                .and_then(|s| s.strip_suffix('Z'))
                .is_some_and(|s| {
                    !s.is_empty()
                        && s.bytes()
                            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-'))
                }))
}

fn hygiene(runner: &Runner, args: &[String], start: OffsetDateTime) -> io::Result<String> {
    let home = runner.home;
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let apply = has("--apply") && !has("--dry-run");
    let scheduled = has("--scheduled") && !has("--dry-run");
    let dir = home.join(".local/state/dotfiles");
    let path = dir.join("hygiene.json");
    let now = (start.unix_timestamp_nanos() / 1_000_000) as i64;
    if args == ["--worktrees"] {
        return repositories::report(runner, now);
    }
    let due =
        |state: &State| !scheduled || !(0..INTERVAL).contains(&now.saturating_sub(state.last_run));
    let skip = || Ok("Host hygiene: next run is not due.".into());
    if scheduled && !due(&read_state(&path, false)?) {
        return skip();
    }
    directory(&dir)?;
    let _lock =
        Lock::at(dir.join("hygiene.lock"), Duration::ZERO, std::thread::sleep).map_err(|_| {
            Error::other("hygiene lock exists; check for an active or interrupted cleanup")
        })?;
    let state = read_state(&path, true)?;
    if !due(&state) {
        return skip();
    }
    let mut reports = BTreeMap::new();
    let mut next = Candidates::new();
    let mut failures = Vec::new();
    for repo in repositories::discover(&home.join("projects"), 2)? {
        runner.active()?;
        let entries = match repositories::clean(runner, &repo, &state.candidates, now, apply) {
            Ok((entries, candidates)) => {
                next.extend(candidates);
                entries
            }
            Err(e) => {
                failures.push(format!(
                    "inspect {}: {e}",
                    repo.strip_prefix(home).unwrap_or(&repo).display()
                ));
                vec![Entry::new(&repo, e.to_string())]
            }
        };
        reports.insert(repo, entries);
    }
    runner.active()?;
    let cache_due = !scheduled || now.saturating_sub(state.last_cache) >= INTERVAL;
    let (text, errors) = if cache_due {
        cache::cleanup(runner, apply, Duration::from_secs(1800))?
    } else {
        ("Cache cleanup is not due.".into(), vec![])
    };
    runner.active()?;
    let status = u8::from(!errors.is_empty());
    failures.extend(errors.into_iter().map(|e| format!("cache cleanup: {e}")));
    let log_dir = logs(home);
    let mut capped = Vec::new();
    if apply {
        directory(&log_dir)?;
        for item in fs::read_dir(&log_dir)? {
            let file = item?.path();
            if !file.as_os_str().as_encoded_bytes().ends_with(b".log") {
                continue;
            }
            match cap(&file, || ()) {
                Ok(Some(result)) => capped.push(Entry::new(file, result)),
                Ok(None) => (),
                Err(e) => {
                    let result = format!("log cap failed: {e}");
                    failures.push(format!("{result}: {}", file.display()));
                    capped.push(Entry::new(file, result));
                }
            }
        }
    }
    let report = serde_json::to_string_pretty(&Report {
        started_at: stamp(start),
        finished_at: stamp(OffsetDateTime::now_utc()),
        apply,
        repositories: reports,
        cache_exit_code: status,
        logs: capped,
    })?;
    let output = format!("{text}\n{report}");
    if apply {
        runner.active()?;
        let cutoff = (start - time::Duration::days(6)).date().to_string();
        for item in fs::read_dir(&log_dir)? {
            let item = item?;
            if item
                .file_name()
                .to_str()
                .is_some_and(|s| expired(s, &cutoff))
                && item.file_type()?.is_file()
            {
                fs::remove_file(item.path())?;
            }
        }
        writeln!(
            append(&log_dir.join(format!("hygiene-{}.log", start.date())))?,
            "{output}"
        )?;
        let state = State {
            last_run: if failures.is_empty() { now } else { 0 },
            last_cache: if cache_due && status == 0 {
                now
            } else {
                state.last_cache
            },
            candidates: next,
        };
        runner.active()?;
        store(&dir, "hygiene.json", &serde_json::to_vec(&state)?)?;
    }
    if failures.is_empty() {
        return Ok(output);
    }
    println!("{output}");
    for failure in &failures {
        println!("hygiene warning: failed: {failure}");
    }
    let count = failures.len();
    Err(Error::other(format!(
        "{count} hygiene {} failed: {}",
        if count == 1 { "check" } else { "checks" },
        failures.join("; ")
    )))
}

pub fn run(home: &Path, args: &[String]) -> Result<String, (u8, String)> {
    if getuid().is_root()
        || !home.is_absolute()
        || home == Path::new("/")
        || (args != ["--worktrees"]
            && args
                .iter()
                .any(|a| !matches!(a.as_str(), "--apply" | "--dry-run" | "--scheduled")))
    {
        return Err((
            1,
            "Usage (as the owning user): ./dotfiles hygiene [--apply] [--scheduled] [--dry-run] | ./dotfiles hygiene --worktrees"
                .into(),
        ));
    }
    let runner = Runner {
        home,
        signal: Arc::default(),
    };
    let mut hooks = Vec::new();
    let result = (|| {
        for sig in [SIGINT, SIGTERM] {
            hooks.push(signal_hook::flag::register_usize(
                sig,
                runner.signal.clone(),
                sig as usize,
            )?);
        }
        hygiene(&runner, args, OffsetDateTime::now_utc())
    })();
    for hook in hooks {
        signal_hook::low_level::unregister(hook);
    }
    let signal = runner.signal.load(Ordering::SeqCst);
    if signal != 0 {
        let _ = signal_hook::low_level::emulate_default_handler(signal as i32);
        return Err((128 + signal as u8, String::new()));
    }
    result.map_err(|e| (1, e.to_string()))
}
