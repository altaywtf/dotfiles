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

    fn record(&self, action: Action) -> io::Result<()> {
        let dir = self.home.join(UPDATES);
        let path = dir.join(MARKER);
        match action {
            Action::Disable => {
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&dir)?;
                checked(&dir, true)?;
                checked(&path, false)?;
                store(&dir, MARKER, b"")
            }
            Action::Enable if checked(&dir, true)? && checked(&path, false)? => {
                fs::remove_file(path)
            }
            _ => Ok(()),
        }
    }

    fn manage(&self, action: Action, mac: bool) -> Outcome {
        if !self.home.is_absolute() || (mac && self.uid == 0) {
            return Err(fail(
                "An absolute user home is required; macOS requires a non-root user",
            ));
        }
        let report = if mac {
            self.launchd(action)
        } else {
            self.systemd(action)
        }?;
        self.record(action)
            .map_err(|e| fail(format!("{report}\nCould not record enrollment: {e}")))?;
        Ok(report)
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
