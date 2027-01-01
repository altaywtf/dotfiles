use super::{Lock, Transaction};
use std::{
    env,
    io::{self, Error},
    path::Path,
    process::{Command, ExitStatus, Output, Stdio},
    time::Duration,
};

struct Checkout<'a> {
    root: &'a Path,
    home: &'a Path,
}

enum Update {
    Current { before: String, revision: String },
    Kept(&'static str),
}

impl Checkout<'_> {
    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> io::Result<Command> {
        let path = env::var_os("PATH").unwrap_or_default();
        let mut cmd = Command::new(program);
        cmd.current_dir(self.root)
            .stdin(Stdio::null())
            .env(
                "PATH",
                env::join_paths(
                    std::iter::once(self.home.join(".local/bin")).chain(env::split_paths(&path)),
                )
                .map_err(Error::other)?,
            )
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
            .env("HOMEBREW_NO_INSTALL_CLEANUP", "1")
            .env("HOMEBREW_NO_UPGRADE_QUIT_CASKS", "1");
        Ok(cmd)
    }

    fn probe(&self, args: &[&str]) -> io::Result<Output> {
        self.command("git")?.args(args).output()
    }

    fn git(&self, args: &[&str]) -> io::Result<String> {
        let out = self.probe(args)?;
        if !out.status.success() {
            return Err(Error::other(format!(
                "git {} failed ({})",
                args[0], out.status
            )));
        }
        Ok(String::from_utf8(out.stdout)
            .map_err(Error::other)?
            .trim_end_matches('\n')
            .into())
    }

    fn head(&self) -> io::Result<(String, String)> {
        let branch = self.probe(&["symbolic-ref", "-q", "HEAD"])?;
        let name = match branch.status.code() {
            Some(1) => String::new(),
            Some(0) => String::from_utf8(branch.stdout)
                .map_err(Error::other)?
                .trim_end()
                .to_owned(),
            _ => return Err(Error::other("Cannot identify checkout branch")),
        };
        Ok((self.git(&["rev-parse", "HEAD"])?, name))
    }

    fn busy(&self) -> io::Result<bool> {
        if !self
            .git(&["status", "--porcelain", "--untracked-files=all"])?
            .is_empty()
        {
            return Ok(true);
        }
        for state in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
            "sequencer",
        ] {
            if self
                .root
                .join(self.git(&["rev-parse", "--git-path", state])?)
                .try_exists()?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn validate_root(&self) -> io::Result<()> {
        if Path::new(&self.git(&["rev-parse", "--show-toplevel"])?).canonicalize()?
            != self.root.canonicalize()?
        {
            return Err(Error::other("Run convergence from the checkout root"));
        }
        Ok(())
    }

    fn sync(&self, follow: Option<&str>, sleep: impl Fn(Duration)) -> io::Result<Update> {
        self.validate_root()?;
        let origin = self.git(&["symbolic-ref", "refs/remotes/origin/HEAD"])?;
        let branch = origin
            .strip_prefix("refs/remotes/origin/")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::other("Missing origin default branch"))?;
        let target = follow.unwrap_or(branch);
        let before = self.head()?;
        let refspec = |name: &str| format!("+refs/heads/{name}:refs/remotes/origin/{name}");
        let default_ref = refspec(branch);
        let target_ref = refspec(target);
        let mut args = vec!["fetch", "--no-tags", "origin", &default_ref];
        if branch != target {
            args.push(&target_ref);
        }
        for delay in [5, 20, 0] {
            let out = self.probe(&args)?;
            if out.status.success() {
                break;
            }
            if delay == 0 {
                return Err(Error::other(format!(
                    "git fetch origin/{target} failed ({})",
                    out.status
                )));
            }
            eprintln!("Fetch failed; retrying in {delay}s");
            sleep(Duration::from_secs(delay));
        }
        if self.head()? != before {
            return Err(Error::other("HEAD or branch changed during fetch"));
        }
        if before.1 != format!("refs/heads/{branch}") {
            return Ok(Update::Kept("not on the default branch"));
        }
        if self.busy()? {
            return Ok(Update::Kept("local changes or unfinished Git operation"));
        }
        if self.git(&["rev-parse", "--symbolic-full-name", "@{upstream}"])? != origin {
            return Err(Error::other("Default branch must track origin"));
        }
        let revision = self.git(&[
            "rev-parse",
            "--verify",
            &format!("refs/remotes/origin/{target}^{{commit}}"),
        ])?;
        match self
            .probe(&["merge-base", "--is-ancestor", &before.0, &revision])?
            .status
            .code()
        {
            Some(0) => (),
            Some(1) => return Ok(Update::Kept("local commits outside the update branch")),
            _ => return Err(Error::other("Cannot check update ancestry")),
        }
        if self.head()? != before {
            return Err(Error::other("Checkout changed before merge"));
        }
        self.git(&[
            "merge",
            "--ff-only",
            "--no-autostash",
            "--no-edit",
            &revision,
        ])?;
        if self.head()? != (revision.clone(), before.1) || self.busy()? {
            return Err(Error::other("Checkout changed during merge"));
        }
        Ok(Update::Current {
            before: before.0,
            revision,
        })
    }

    fn launch(&self, action: &str) -> io::Result<ExitStatus> {
        self.command(self.root.join("dotfiles"))?
            .arg(action)
            .status()
    }

    fn maintain(&self) -> Result<(), (u8, String)> {
        let fail = |err: Error| (1, err.to_string());
        if !self
            .command("mise")
            .map_err(fail)?
            .arg("trust")
            .arg(self.root.join("mise.toml"))
            .status()
            .map_err(fail)?
            .success()
        {
            return Err((1, "mise trust failed".into()));
        }
        drop(Transaction::maintenance(self.home)?);
        let status = self.launch("maintain").map_err(fail)?;
        if !status.success() {
            return Err((
                status
                    .code()
                    .and_then(|n| u8::try_from(n).ok())
                    .unwrap_or(1),
                "dotfiles maintain failed".into(),
            ));
        }
        Ok(())
    }

    // Scheduled jobs start through this checkout, so a launcher that cannot
    // start would also block the run that repairs it.
    fn keep_launcher(&self, before: &str, revision: &str) -> io::Result<()> {
        if before == revision || self.launch("prepare").is_ok_and(|status| status.success()) {
            return Ok(());
        }
        if self.git(&["rev-parse", "HEAD"])? != revision || self.busy()? {
            return Err(Error::other("Checkout changed during maintenance"));
        }
        self.git(&["reset", "--quiet", "--keep", before])?;
        eprintln!("The launcher at {revision} cannot start; returned to {before}");
        Ok(())
    }

    fn update_source(&self) -> io::Result<()> {
        let (_, Some(source)) = super::fragments::directories(self.home, None)? else {
            return Ok(());
        };
        let src = Checkout {
            root: &source,
            home: self.home,
        };
        let Ok(root) = src.git(&["rev-parse", "--show-toplevel"]) else {
            return Ok(());
        };
        let root = Path::new(&root).canonicalize()?;
        if root == self.root.canonicalize()? {
            return Ok(());
        }
        let old = rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
        let result = Checkout {
            root: &root,
            home: self.home,
        }
        .sync(None, std::thread::sleep);
        rustix::process::umask(old);
        if let Update::Kept(reason) = result? {
            eprintln!("Kept agent source: {reason}");
        }
        Ok(())
    }
}

pub(crate) fn run(home: &Path) -> Result<String, (u8, String)> {
    let fail = |err: Error| (1, err.to_string());
    let root = env::current_dir().map_err(fail)?;
    let repo = Checkout { root: &root, home };
    repo.validate_root().map_err(fail)?;
    let dir = repo
        .git(&["rev-parse", "--absolute-git-dir"])
        .map_err(fail)?;
    let _lock = Lock::at(
        Path::new(&dir).join("dotfiles-converge.lock"),
        Duration::from_secs(900),
        std::thread::sleep,
    )
    .map_err(fail)?;
    let (before, revision) = match repo
        .sync(Some("verified"), std::thread::sleep)
        .map_err(fail)?
    {
        Update::Kept(reason) => return Ok(format!("Kept checkout: {reason}; convergence skipped")),
        Update::Current { before, revision } => (before, revision),
    };
    let source = repo.update_source();
    if let Err(e) = &source {
        eprintln!("Agent source update failed: {e}");
    }
    if let Err(e) = repo.maintain() {
        if let Err(kept) = repo.keep_launcher(&before, &revision) {
            eprintln!("Cannot restore the previous launcher: {kept}");
        }
        return Err(e);
    }
    source.map_err(fail)?;
    Ok(format!("Dotfiles converged at {revision}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, fs};

    #[test]
    fn retry_preserves_the_checked_out_branch() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let source = home.join("source");
        let root = home.join("repo");
        fs::create_dir(&source)?;
        let git = |dir: &Path, args: &[&str]| {
            let out = Command::new("git")
                .current_dir(dir)
                .env_clear()
                .env("HOME", home)
                .env("PATH", "/usr/bin:/bin")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=test@example.org",
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&source, &["init", "-b", "main"]);
        git(&source, &["commit", "--allow-empty", "-m", "old"]);
        git(home, &["clone", "source", "repo"]);
        git(&source, &["commit", "--allow-empty", "-m", "new"]);
        let checkout = Checkout { root: &root, home };
        let before = checkout.head()?;
        let delays = RefCell::new(Vec::new());
        let sync = |f: &dyn Fn(Duration)| checkout.sync(Some("verified"), f);
        assert!(sync(&|d| delays.borrow_mut().push(d.as_secs())).is_err());
        assert_eq!(*delays.borrow(), [5, 20]);
        assert_eq!(checkout.head()?, before);
        let result = sync(&|_| {
            git(&source, &["branch", "verified"]);
            git(&root, &["switch", "-c", "local"]);
        });
        assert!(result.err().unwrap().to_string().contains("branch changed"));
        assert_eq!(
            checkout.head()?,
            (before.0.clone(), "refs/heads/local".into())
        );
        git(&root, &["switch", "main"]);
        let away = home.join("away");
        fs::rename(&source, &away)?;
        assert!(matches!(
            sync(&|_| fs::rename(&away, &source).unwrap())?,
            Update::Current { .. }
        ));
        assert_ne!(checkout.head()?.0, before.0);
        Ok(())
    }

    #[test]
    fn checkout_lock_recovers_stale_owners_and_waits_for_live_updates() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("dotfiles-converge.lock");
        fs::create_dir(&path)?;
        fs::write(
            path.join("owner.json"),
            r#"{"pid":2147483647,"bootTime":0}"#,
        )?;
        let mut first = Some(Lock::at(path.clone(), Duration::ZERO, |_| panic!())?);
        assert!(Lock::at(path.clone(), Duration::ZERO, |_| panic!()).is_err());
        let mut delays = vec![];
        let second = Lock::at(path.clone(), Duration::from_secs(900), |d| {
            delays.push(d.as_secs());
            if delays.len() == 3 {
                drop(first.take());
            }
        })?;
        assert_eq!(delays, [5, 10, 20]);
        drop(second);
        assert!(!path.exists());
        Ok(())
    }
}
