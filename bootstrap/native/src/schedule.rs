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

struct EnrollmentLock(fs::File);

impl Drop for EnrollmentLock {
    fn drop(&mut self) {
        // A concurrent fork can retain a copy of the descriptor until exec.
        let _ = self.0.unlock();
    }
}

fn check_runner(argument: &str) -> Result<(), Failure> {
    let path = Path::new(argument.trim());
    if path.is_absolute() && path.ends_with("maintenance/run.ts") && !path.is_file() {
        return Err(fail(RECOVERY));
    }
    Ok(())
}

fn check_job(path: &Path, mac: bool) -> Result<(), Failure> {
    if !checked(path, false).map_err(fail)? {
        return Ok(());
    }
    let job = fs::read_to_string(path).map_err(fail)?;
    if mac {
        for item in job.split("<string>").skip(1) {
            if let Some((arg, _)) = item.split_once("</string>") {
                check_runner(&quick_xml::escape::unescape(arg).map_err(fail)?)?;
            }
        }
    } else {
        for line in job
            .lines()
            .filter(|s| s.trim_start().starts_with("ExecStart="))
        {
            for arg in line.split('"').skip(1).step_by(2) {
                check_runner(arg)?;
            }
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
        let dir = self.home.join(UPDATES);
        let path = dir.join("software-update.json");
        if checked(&dir, true).map_err(fail)? && checked(&path, false).map_err(fail)? {
            return fs::read_to_string(path).map(Some).map_err(fail);
        }
        Ok(None)
    }

    fn begin(&self, intent: &[u8]) -> Result<(), Failure> {
        store(&self.home.join(UPDATES), PENDING, intent).map_err(fail)
    }

    fn record(&self, action: Action, lock: &fs::File) -> io::Result<()> {
        let dir = self.home.join(UPDATES);
        let path = dir.join(MARKER);
        checked(&dir, true)?;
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

    fn enrollment_status(&self) -> Result<(), Failure> {
        let dir = self.home.join(UPDATES);
        if !checked(&dir, true).map_err(fail)? {
            return Ok(());
        }
        let lock = fs::File::open(&dir).map_err(fail)?;
        lock.try_lock_shared().map_err(lock_error)?;
        let _guard = EnrollmentLock(lock);
        let pending = dir.join(PENDING);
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
        if !self.home.is_absolute() || (mac && self.uid == 0) {
            return Err(fail(
                "An absolute user home is required; macOS requires a non-root user",
            ));
        }
        let dir = self.home.join(UPDATES);
        let pending = dir.join(PENDING);
        let enrollment_lock = if matches!(action, Action::Enable | Action::Disable) {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .map_err(fail)?;
            checked(&dir, true).map_err(fail)?;
            let lock = fs::File::open(&dir).map_err(fail)?;
            lock.try_lock().map_err(lock_error)?;
            let guard = EnrollmentLock(lock);
            checked(&pending, false).map_err(fail)?;
            checked(&dir.join(MARKER), false).map_err(fail)?;
            Some(guard)
        } else {
            None
        };
        let result = if mac {
            self.launchd(action)
        } else {
            self.systemd(action)
        };
        // The first enrollment may have created the directory during the scheduler probe.
        if matches!(action, Action::Status)
            && let Err((code, problem)) = self.enrollment_status()
        {
            let (code, report) = match result {
                Ok(report) => (code, report),
                Err(failure) => failure,
            };
            return Err((code, format!("{report}\n{problem}")));
        }
        let report = result?;
        if let Some(lock) = enrollment_lock {
            self.record(action, &lock.0)
                .map_err(|e| fail(format!("{report}\nCould not record enrollment: {e}")))?;
        }
        Ok(report)
    }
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
