use crate::clients::{Reply, capture};
use crate::{checked, transaction::store};
use rustix::process::getuid;
use std::fs;
use std::io::{self, IsTerminal};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;

mod darwin;
mod linux;
#[cfg(test)]
mod tests;

type Failure = (u8, String);
type Outcome = Result<String, Failure>;
const DISABLED: &str = "Software maintenance disabled; any running update was stopped.";
const UPDATES: &str = ".local/state/dotfiles/updates";
const MARKER: &str = "software-update.disabled";
const PENDING: &str = "software-update.pending";
const RECOVERY: &str = "Updater entrypoint maintenance/run.ts is missing; see docs/software-updates.md#recover-an-older-schedule";
const NATIVE_RECOVERY: &str = "Updater checkout launcher ./dotfiles is missing; see docs/software-updates.md#recover-an-older-schedule";

struct EnrollmentLock(fs::File);

impl Drop for EnrollmentLock {
    fn drop(&mut self) {
        // A concurrent fork can retain a copy of the descriptor until exec.
        let _ = self.0.unlock();
    }
}

fn check_runner<'a>(args: impl IntoIterator<Item = &'a str>) -> Result<(), Failure> {
    for (index, arg) in args.into_iter().enumerate() {
        if matches!(arg, "software-update" | "--") {
            break;
        }
        let path = Path::new(arg);
        if !path.is_absolute() {
            continue;
        }
        if index == 0 && path.ends_with("dotfiles") && !path.is_file() {
            return Err(fail(NATIVE_RECOVERY));
        }
        if path.ends_with("maintenance/run.ts") && !path.is_file() {
            return Err(fail(RECOVERY));
        }
    }
    Ok(())
}

fn check_loaded(job: &str) -> Result<(), Failure> {
    let mut lines = job.lines().map(str::trim);
    if lines.any(|line| line == "arguments = {") {
        check_runner(lines.take_while(|line| *line != "}"))?;
    }
    Ok(())
}

fn check_job(path: &Path, mac: bool) -> Result<(), Failure> {
    if !checked(path, false).map_err(fail)? {
        return Ok(());
    }
    let job = fs::read_to_string(path).map_err(fail)?;
    if mac {
        let Some((_, array)) = job.split_once("<key>ProgramArguments</key>") else {
            return Ok(());
        };
        let args = array
            .split("</array>")
            .next()
            .unwrap_or_default()
            .split("<string>")
            .skip(1)
            .filter_map(|s| s.split_once("</string>"))
            .map(|(arg, _)| quick_xml::escape::unescape(arg).map_err(fail))
            .collect::<Result<Vec<_>, _>>()?;
        check_runner(args.iter().map(|s| s.as_ref()))?;
    } else {
        for line in job
            .lines()
            .filter_map(|s| s.trim_start().strip_prefix("ExecStart="))
        {
            let mut rest = line;
            check_runner(std::iter::from_fn(|| {
                let text = rest.trim_start();
                if text.is_empty() {
                    return None;
                }
                let (arg, tail) = if let Some(quote @ ('"' | '\'')) = text.chars().next() {
                    text[1..].split_once(quote)?
                } else {
                    text.split_once(char::is_whitespace).unwrap_or((text, ""))
                };
                rest = tail;
                Some(arg)
            }))?;
        }
    }
    Ok(())
}

fn fail(message: impl ToString) -> Failure {
    (1, message.to_string())
}

#[derive(Clone, Copy)]
enum Action {
    Enable,
    Disable,
    Run,
    Status,
}

struct Scheduler<'a> {
    home: &'a Path,
    uid: u32,
    daemons: &'a Path,
    config: PathBuf,
    identity: Option<PathBuf>,
    temporary: PathBuf,
    interactive: bool,
    #[cfg(test)]
    bin: Option<&'a Path>,
}

impl Scheduler<'_> {
    fn state_dir(&self, create: bool) -> io::Result<Option<PathBuf>> {
        let mut dir = self.home.to_owned();
        for component in UPDATES.split('/') {
            dir.push(component);
            if !checked(&dir, true)? {
                if !create {
                    return Ok(None);
                }
                match fs::DirBuilder::new().mode(0o700).create(&dir) {
                    Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                    _ => (),
                }
                if !checked(&dir, true)? {
                    return Err(io::Error::other("enrollment directory disappeared"));
                }
            }
        }
        Ok(Some(dir))
    }

    fn command(&self, program: &str) -> Command {
        #[cfg(test)]
        if let Some(bin) = self.bin {
            let path = bin.join(Path::new(program).file_name().unwrap());
            let mut command = if program == "/usr/bin/sudo" {
                Command::new(path)
            } else {
                let mut shell = Command::new("/bin/sh");
                shell.arg(path);
                shell
            };
            command.env_clear().env("HOME", self.home).env("PATH", bin);
            return command;
        }
        let mut command = Command::new(program);
        command.env("HOME", self.home);
        command
    }

    fn query(&self, program: &str, args: &[&str]) -> Result<Reply, Failure> {
        capture(self.command(program).args(args), program)
            .map_err(|e| fail(format!("{program}: {e}")))
    }

    fn receipt(&self) -> Result<Option<String>, Failure> {
        let Some(dir) = self.state_dir(false).map_err(fail)? else {
            return Ok(None);
        };
        let path = dir.join("software-update.json");
        if checked(&path, false).map_err(fail)? {
            return fs::read_to_string(path).map(Some).map_err(fail);
        }
        Ok(None)
    }

    fn begin(&self, intent: &[u8]) -> Result<(), Failure> {
        let dir = self
            .state_dir(false)
            .map_err(fail)?
            .ok_or_else(|| fail("Missing enrollment directory"))?;
        checked(&dir.join(PENDING), false).map_err(fail)?;
        checked(&dir.join(MARKER), false).map_err(fail)?;
        store(&dir, PENDING, intent).map_err(fail)
    }

    fn record(&self, action: Action, lock: &fs::File) -> io::Result<()> {
        let dir = self
            .state_dir(false)?
            .ok_or_else(|| io::Error::other("missing enrollment directory"))?;
        use std::os::unix::fs::MetadataExt;
        let held = lock.metadata()?;
        let current = dir.metadata()?;
        if (held.dev(), held.ino()) != (current.dev(), current.ino()) {
            return Err(io::Error::other("enrollment directory changed"));
        }
        let path = dir.join(MARKER);
        checked(&dir.join(PENDING), false)?;
        let disabled = checked(&path, false)?;
        match action {
            Action::Disable => store(&dir, MARKER, b"")?,
            Action::Enable if disabled => {
                fs::remove_file(path)?;
                lock.sync_all()?;
            }
            Action::Enable => (),
            _ => unreachable!("only enrollment changes update the preference"),
        }
        fs::remove_file(dir.join(PENDING))?;
        lock.sync_all()
    }

    fn reader(&self) -> Result<Option<EnrollmentLock>, Failure> {
        let Some(dir) = self.state_dir(false).map_err(fail)? else {
            return Ok(None);
        };
        let lock = fs::File::open(&dir).map_err(fail)?;
        lock.try_lock_shared().map_err(lock_error)?;
        Ok(Some(EnrollmentLock(lock)))
    }

    fn enrollment_status(&self) -> Result<(), Failure> {
        let pending = self.home.join(UPDATES).join(PENDING);
        if !checked(&pending, false).map_err(fail)? {
            return Ok(());
        }
        let intent = match fs::read(pending).map_err(fail)?.as_slice() {
            b"enable" => "enable",
            b"disable" => "disable",
            _ => return Err(fail("Invalid pending enrollment")),
        };
        Err(fail(format!(
            "Incomplete schedule {intent}; retry ./dotfiles schedule {intent} or run ./dotfiles schedule disable to leave updates off"
        )))
    }

    fn manage(&self, action: Action, mac: bool) -> Outcome {
        self.manage_with(action, mac, || ())
    }

    fn manage_with(&self, action: Action, mac: bool, waiting_for_reader: impl FnOnce()) -> Outcome {
        if !self.home.is_absolute() || (mac && self.uid == 0) {
            return Err(fail(
                "An absolute user home is required; macOS requires a non-root user",
            ));
        }
        let probe = || {
            if mac {
                self.launchd(action)
            } else {
                self.systemd(action)
            }
        };
        if matches!(action, Action::Run) {
            return probe();
        }
        if matches!(action, Action::Status) {
            let reader = self.reader();
            let mut result = probe();
            let preference = match reader {
                Ok(Some(_guard)) => self.enrollment_status(),
                // Preserve scheduler diagnostics during a write. If it completed
                // or created the directory mid-probe, discard the stale sample.
                _ => match self.reader() {
                    Ok(Some(_guard)) => {
                        result = probe();
                        self.enrollment_status()
                    }
                    Ok(None) => Ok(()),
                    Err(error) => Err(error),
                },
            };
            return match preference {
                Ok(()) => result,
                Err(error) => with_problem(result, error),
            };
        }
        // Serialize writers separately so a reader never impersonates a writer.
        let writer = fs::File::open(self.home).map_err(fail)?;
        writer.try_lock().map_err(lock_error)?;
        let _writer = EnrollmentLock(writer);
        let stop_without_record = |problem: String| {
            with_problem(
                probe(),
                fail(format!(
                    "Could not record enrollment: {problem}; retry ./dotfiles schedule disable"
                )),
            )
        };
        let dir = match self.state_dir(true) {
            Ok(Some(dir)) => dir,
            Ok(None) => return Err(fail("Missing enrollment directory")),
            Err(e)
                if matches!(action, Action::Disable)
                    && matches!(self.state_dir(false), Ok(None)) =>
            {
                return stop_without_record(e.to_string());
            }
            Err(e) => return Err(fail(e)),
        };
        let lock = fs::File::open(&dir).map_err(fail)?;
        if let Err(error) = lock.try_lock() {
            if !matches!(error, fs::TryLockError::WouldBlock) {
                return Err(lock_error(error));
            }
            // A pre-upgrade writer only owns the directory. Never bypass it.
            lock.try_lock_shared().map_err(lock_error)?;
            waiting_for_reader();
            lock.lock().map_err(fail)?;
        }
        let guard = EnrollmentLock(lock);
        if matches!(action, Action::Disable) {
            // We own both locks. A bad marker must not keep the scheduler running.
            if let Err((_, problem)) = self.begin(b"disable") {
                return stop_without_record(problem);
            }
        } else {
            checked(&dir.join(PENDING), false).map_err(fail)?;
            checked(&dir.join(MARKER), false).map_err(fail)?;
        }
        let report = probe()?;
        self.record(action, &guard.0)
            .map_err(|e| fail(format!("{report}\nCould not record enrollment: {e}; retry ./dotfiles schedule disable to leave updates off")))?;
        Ok(report)
    }
}

fn with_problem(result: Outcome, (code, problem): Failure) -> Outcome {
    let (code, report) = match result {
        Ok(report) => (code, report),
        Err(failure) => failure,
    };
    Err((code, format!("{report}\n{problem}")))
}

fn lock_error(error: fs::TryLockError) -> Failure {
    match error {
        fs::TryLockError::WouldBlock => fail("Schedule enrollment in progress; retry shortly"),
        fs::TryLockError::Error(e) => fail(format!("Cannot lock enrollment: {e}")),
    }
}

pub fn run(home: &Path, args: &[String]) -> Result<String, (u8, String)> {
    let action = match args {
        [s] if s == "enable" => Action::Enable,
        [s] if s == "disable" => Action::Disable,
        [s] if s == "run" => Action::Run,
        [s] if s == "status" => Action::Status,
        _ => {
            return Err((
                2,
                "Usage: ./dotfiles schedule <enable|disable|run|status>".into(),
            ));
        }
    };
    let setting = |name| {
        std::env::var_os(name)
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    };
    Scheduler {
        home,
        uid: getuid().as_raw(),
        daemons: Path::new("/Library/LaunchDaemons"),
        config: setting("DEVBOX_CONFIG")
            .unwrap_or_else(|| home.join(".config/dotfiles/devbox.env")),
        identity: setting("SUDO_AGE_IDENTITY_FILE"),
        temporary: setting("TMPDIR").unwrap_or_else(|| PathBuf::from("/tmp")),
        interactive: io::stdin().is_terminal(),
        #[cfg(test)]
        bin: None,
    }
    .manage(action, cfg!(target_os = "macos"))
}
