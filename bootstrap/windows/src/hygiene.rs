use std::{
    env, fs,
    io::{self, Error, Read, Seek},
    path::Path,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

#[path = "../../native/src/hygiene/repositories/inventory.rs"]
mod inventory;
#[path = "../../native/src/hygiene/repositories/report.rs"]
mod report;

struct Runner<'a> {
    home: &'a Path,
    deadline: Instant,
}

impl Runner<'_> {
    fn active(&self) -> io::Result<()> {
        if Instant::now() >= self.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

struct Git<'a> {
    runner: &'a Runner<'a>,
    repo: &'a Path,
}

impl<'a> Git<'a> {
    fn at(runner: &'a Runner<'a>, repo: &'a Path) -> Self {
        Self { runner, repo }
    }

    fn run(&self, args: &[&str]) -> io::Result<Output> {
        self.runner.active()?;
        let mut file = tempfile::tempfile()?;
        let mut child = Command::new("git")
            .current_dir(self.repo)
            .args(args)
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(file.try_clone()?)
            .spawn()?;
        let deadline = self
            .runner
            .deadline
            .min(Instant::now() + Duration::from_secs(60));
        let limit = 32 * 1024 * 1024;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline || file.metadata()?.len() > limit {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::other("Git exceeded inspection limits"));
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        file.rewind()?;
        let mut stdout = Vec::new();
        file.take(limit + 1).read_to_end(&mut stdout)?;
        if stdout.len() as u64 > limit {
            return Err(Error::other("Git output too large"));
        }
        Ok(Output {
            status,
            stdout,
            stderr: Vec::new(),
        })
    }
}

fn owned(path: &Path) -> io::Result<bool> {
    // Git also enforces safe.directory. Reject redirected checkout directories.
    Ok(!super::linked(&fs::symlink_metadata(path)?))
}

#[cfg(windows)]
fn git_home(path: &Path) -> io::Result<std::path::PathBuf> {
    // Git expands DOS short names and prints drive paths without the verbatim prefix.
    let canonical = path.canonicalize()?;
    let text = canonical
        .to_str()
        .ok_or_else(|| Error::other("invalid profile path"))?;
    let drive = Path::new(text.strip_prefix(r"\\?\").unwrap_or(text));
    if !drive.is_absolute() || !inventory::real(drive)? {
        return Err(Error::other("expected an unlinked drive path"));
    }
    Ok(drive.to_owned())
}

pub(super) fn run() -> super::Result<()> {
    let home = std::path::PathBuf::from(env::var_os("USERPROFILE").ok_or("missing USERPROFILE")?);
    if !home.is_absolute() || home.parent().is_none() || !inventory::real(&home)? {
        return Err("expected an absolute, unlinked user profile".into());
    }
    #[cfg(windows)]
    let home = git_home(&home)?;
    let runner = Runner {
        home: &home,
        deadline: Instant::now() + Duration::from_secs(900),
    };
    // Windows has no lsof. Git evidence alone cannot establish inactivity.
    println!(
        "{}",
        report::scan(&runner, &[], |_, _| Ok("activity unknown"))?
    );
    Ok(())
}
