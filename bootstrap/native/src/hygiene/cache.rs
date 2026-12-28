use super::*;
use std::{env, os::unix::fs::PermissionsExt};

struct Cache<'a> {
    runner: &'a Runner<'a>,
    apply: bool,
    deadline: Instant,
    text: String,
    errors: Vec<String>,
}

fn available(name: &str) -> bool {
    env::split_paths(&env::var_os("PATH").unwrap_or_default()).any(|dir| {
        dir.join(name)
            .metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

fn safe_mise(version: &str) -> bool {
    let mut parts = version.split('.');
    let (Some(year), Some(month), Some(patch)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let patch = patch
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .unwrap_or("");
    let number = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse::<u32>().ok())
            .flatten()
    };
    matches!(
        (number(year), number(month), number(patch)),
        (Some(y), Some(m), Some(p)) if (y, m, p) >= (2026, 10, 9)
    )
}

fn gb(value: Option<f64>) -> String {
    value.map_or_else(|| "unknown".into(), |n| format!("{:.1}G", n / 1_048_576.))
}

fn real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

fn text(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| Error::other("non-UTF-8 cache path"))
}

impl Cache<'_> {
    fn log(&mut self, message: impl std::fmt::Display) {
        self.text.push_str(&format!(
            "{} cache-cleanup {message}\n",
            stamp(OffsetDateTime::now_utc())
        ));
    }

    fn warn(&mut self, message: String, detail: &str) {
        let suffix = if detail.is_empty() {
            String::new()
        } else {
            format!(": {detail}")
        };
        self.log(format!("warning: {message}{suffix}"));
        self.errors.push(message);
    }

    fn active(&self) -> io::Result<()> {
        self.runner.active()?;
        if Instant::now() >= self.deadline {
            return Err(ErrorKind::TimedOut.into());
        }
        Ok(())
    }

    fn command(&self, name: &str, args: &[&str]) -> io::Result<Reply> {
        self.active()?;
        let result = self
            .runner
            .execute(self.runner.home, name, args, self.deadline);
        self.active()?;
        Ok(result.unwrap_or_else(|e| Reply {
            code: None,
            stdout: String::new(),
            stderr: format!("could not run: {e}"),
        }))
    }

    fn checked(&mut self, name: &str, args: &[&str]) -> io::Result<Reply> {
        let result = self.command(name, args)?;
        if result.code != Some(0) {
            let detail = result
                .stderr
                .lines()
                .chain(result.stdout.lines())
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .take(3)
                .collect::<Vec<_>>()
                .join(" ");
            self.warn(
                format!(
                    "{name} {} exited {}",
                    args.join(" "),
                    result.code.unwrap_or(1)
                ),
                &detail.chars().take(400).collect::<String>(),
            );
        }
        Ok(result)
    }

    fn used(&mut self) -> io::Result<Option<f64>> {
        let volume = if Path::new("/System/Volumes/Data").exists() {
            "/System/Volumes/Data"
        } else {
            "/"
        };
        let reply = self.checked("df", &["-k", volume])?;
        let value = reply
            .stdout
            .trim()
            .lines()
            .nth(1)
            .and_then(|line| line.split_whitespace().nth(2))
            .and_then(|n| n.parse::<f64>().ok())
            .filter(|n| n.is_finite());
        if value.is_none() {
            self.warn("disk usage unavailable".into(), "");
        }
        Ok(value)
    }

    fn prune(&mut self, path: &Path, days: u8, keep_locks: bool) -> io::Result<()> {
        if !real_dir(path) {
            return Ok(());
        }
        let path = text(path)?;
        self.log(format!("prune files older than {days} days under {path}"));
        let age = format!("+{days}");
        let mut args = vec![path, "-type", "f"];
        if keep_locks {
            args.extend(["!", "-name", "*.lock"]);
        }
        args.extend([
            "-mtime",
            &age,
            if self.apply { "-delete" } else { "-print0" },
        ]);
        let found = self.checked("find", &args)?;
        if self.apply {
            self.checked(
                "find",
                &[path, "-mindepth", "1", "-type", "d", "-empty", "-delete"],
            )?;
        } else {
            let count = found.stdout.split('\0').filter(|s| !s.is_empty()).count();
            self.text
                .push_str(&format!("  would remove {count} files\n"));
        }
        Ok(())
    }

    fn remove(&mut self, path: &Path) -> io::Result<()> {
        self.active()?;
        if self.apply {
            let result = if real_dir(path) {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            };
            if result.is_err() {
                self.warn(format!("could not remove {}", path.display()), "");
            }
        }
        Ok(())
    }

    fn builds(&mut self) -> io::Result<()> {
        let home = self.runner.home.canonicalize()?;
        let mut builds = Vec::new();
        for relative in ROOTS {
            let root = home.join(relative);
            if !real_dir(&root) || !root.canonicalize().is_ok_and(|p| p == root) {
                continue;
            }
            let found = self.checked(
                "find",
                &[
                    text(&root)?,
                    "-maxdepth",
                    "5",
                    "(",
                    "-name",
                    "node_modules",
                    "-o",
                    "-name",
                    ".git",
                    ")",
                    "-prune",
                    "-o",
                    "-type",
                    "f",
                    "-name",
                    "CACHEDIR.TAG",
                    "-print0",
                ],
            )?;
            if found.code != Some(0) {
                continue;
            }
            for marker in found.stdout.split_terminator('\0').map(Path::new) {
                self.active()?;
                let Some(dir) = marker.parent() else { continue };
                if marker.ends_with("CACHEDIR.TAG")
                    && dir.starts_with(&root)
                    && matches!(
                        dir.file_name().and_then(|s| s.to_str()),
                        Some("target" | ".build")
                    )
                    && dir
                        .parent()
                        .is_some_and(|parent| parent.join(".git").exists())
                    && marker.canonicalize().is_ok_and(|p| p == marker)
                    && fs::read(marker).is_ok_and(|s| {
                        s.starts_with(b"Signature: 8a477f597d28d172789f06886806bc55")
                    })
                {
                    builds.push(dir.to_owned());
                }
            }
        }
        builds.sort();
        let mut removed: Vec<PathBuf> = Vec::new();
        for dir in builds {
            if removed.iter().any(|parent| dir.starts_with(parent)) {
                continue;
            }
            let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else {
                continue;
            };
            if self
                .command(
                    "git",
                    &[
                        "-C",
                        text(parent)?,
                        "check-ignore",
                        "-q",
                        text(Path::new(name))?,
                    ],
                )?
                .code
                != Some(0)
            {
                continue;
            }
            let recent = self.checked("find", &[text(&dir)?, "-mtime", "-3", "-print", "-quit"])?;
            if recent.code != Some(0) || !recent.stdout.is_empty() {
                continue;
            }
            self.log(format!(
                "remove build output idle for 3 days: {}",
                dir.display()
            ));
            self.remove(&dir)?;
            removed.push(dir);
        }
        Ok(())
    }

    fn installs(&mut self) -> io::Result<()> {
        let remote = self.runner.home.join(".claude/remote");
        if !available("pgrep") || !real_dir(&self.runner.home.join(".claude")) || !real_dir(&remote)
        {
            return Ok(());
        }
        for root in [remote.join("ccd-cli"), remote.join("srv")] {
            if !real_dir(&root) {
                continue;
            }
            let Ok(items) = fs::read_dir(root) else {
                continue;
            };
            let mut installs = items
                .flatten()
                .filter_map(|item| {
                    let path = item.path();
                    Some((path.metadata().ok()?.modified().ok()?, path))
                })
                .collect::<Vec<_>>();
            installs.sort_by_key(|(mtime, _)| std::cmp::Reverse(*mtime));
            for (_, path) in installs.into_iter().skip(1) {
                let mut pattern = String::new();
                for ch in text(&path)?.chars() {
                    if r".[]()*+?{}|^$\".contains(ch) {
                        pattern.push('\\');
                    }
                    pattern.push(ch);
                }
                match self.command("pgrep", &["-f", &pattern])?.code {
                    Some(0) => (),
                    Some(1) => {
                        self.log(format!(
                            "remove superseded Claude remote install: {}",
                            path.display()
                        ));
                        self.remove(&path)?;
                    }
                    _ => self.warn(
                        format!("cannot tell whether {} is running; kept", path.display()),
                        "",
                    ),
                }
            }
        }
        Ok(())
    }

    fn mutate(&mut self, name: &str, args: &[&str]) -> io::Result<()> {
        if self.apply {
            self.checked(name, args)?;
        } else {
            self.log(format!("dry-run: {name} {}", args.join(" ")));
        }
        Ok(())
    }

    fn run(&mut self) -> io::Result<()> {
        let home = self.runner.home;
        let before = self.used()?;
        self.log(format!(
            "start used={} dry_run={}",
            gb(before),
            u8::from(!self.apply)
        ));
        for (path, days) in [
            ("Library/Developer/Xcode/DerivedData", 30),
            ("Library/Developer/CoreSimulator/Caches", 30),
            ("Library/Logs/CoreSimulator", 14),
            (".gradle/caches/build-cache-1", 30),
            (".gradle/daemon", 14),
            ("Library/Caches/go-build", 30),
            ("Library/Logs/DiagnosticReports", 30),
        ] {
            self.prune(&home.join(path), days, false)?;
        }
        let codex = env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".codex"));
        for (path, days) in [
            ("archived_sessions", 30),
            ("sessions", 90),
            ("visualizations", 30),
            (".tmp", 7),
        ] {
            self.prune(&codex.join(path), days, path == ".tmp")?;
        }
        self.builds()?;
        self.installs()?;
        if available("xcrun") && self.command("xcrun", &["--find", "simctl"])?.code == Some(0) {
            self.log("delete unavailable simulators");
            self.mutate("xcrun", &["simctl", "delete", "unavailable"])?;
        }
        if available("pnpm") {
            self.log("pnpm store prune");
            self.mutate("pnpm", &["store", "prune"])?;
        }
        if available("mise") {
            let version = self.command("mise", &["--version"])?;
            if version.code == Some(0) && safe_mise(&version.stdout) {
                self.log("mise prune unused runtime versions");
                self.mutate("mise", &["prune", "--yes"])?;
            } else {
                self.log(
                    "skip mise prune: mise older than 2026.10.9 may delete versions still in use",
                );
            }
        }
        if available("docker") && self.command("docker", &["info"])?.code == Some(0) {
            self.log("docker build cache older than 7 days");
            self.mutate(
                "docker",
                &["builder", "prune", "-f", "--filter", "until=168h"],
            )?;
        }
        let after = self.used()?;
        self.log(format!(
            "done used={} freed={}",
            gb(after),
            gb(before.zip(after).map(|(a, b)| a - b))
        ));
        Ok(())
    }
}

pub(super) fn cleanup(
    runner: &Runner,
    apply: bool,
    timeout: Duration,
) -> io::Result<(String, Vec<String>)> {
    let mut cache = Cache {
        runner,
        apply,
        deadline: Instant::now() + timeout,
        text: String::new(),
        errors: Vec::new(),
    };
    if let Err(e) = cache.run() {
        if e.kind() != ErrorKind::TimedOut {
            return Err(e);
        }
        cache.warn(format!("timed out after {}ms", timeout.as_millis()), "");
    }
    Ok((cache.text, cache.errors))
}
