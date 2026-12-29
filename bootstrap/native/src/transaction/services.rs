use super::{Selection, Transaction};
use std::io::{self, Error, ErrorKind};
use std::path::Path;
use std::process::Command;

fn detached() -> bool {
    std::env::var_os("DOTFILES_TEMPORARY_SOURCE").is_some_and(|v| v == "1")
}

pub(super) fn omit_updater(repo: &Path, target: Selection) -> io::Result<bool> {
    if detached() {
        return Ok(true);
    }
    if target != Selection::DevboxManaged
        && !repo.join("bootstrap/native/active").try_exists()?
        && repo.join("maintenance/run.ts").try_exists()?
        && ![
            "node_modules/effect/package.json",
            "node_modules/@effect/platform-node/package.json",
        ]
        .iter()
        .all(|file| repo.join(file).is_file())
    {
        eprintln!(
            "Scheduled updates omitted: restore updater dependencies with `mise exec -- pnpm install --frozen-lockfile`, then run `./dotfiles maintain`"
        );
        return Ok(true);
    }
    Ok(false)
}

pub(super) fn temporary(home: &Path) -> io::Result<()> {
    let here = std::env::current_dir()?;
    inspect_updater(home, if detached() { None } else { Some(&here) })
}

fn inspect_updater(home: &Path, repair: Option<&Path>) -> io::Result<()> {
    'files: for (file, xml) in [
        (
            ".config/systemd/user/dotfiles-software-update.service",
            false,
        ),
        (
            "Library/LaunchAgents/local.dotfiles.software-update.plist",
            true,
        ),
    ] {
        let path = home.join(file);
        let content = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let (open, end, action) = if xml {
            ("<string>", "</string>", "<string>software-update</string>")
        } else {
            ("\"", "\"", "software-update")
        };
        for (index, _) in content.match_indices(open) {
            let Some((arg, rest)) = content[index + open.len()..].split_once(end) else {
                continue;
            };
            let Some(raw) = arg.strip_suffix("/maintenance/run.ts").or_else(|| {
                arg.strip_suffix("/dotfiles")
                    .filter(|_| rest.trim_start().starts_with(action))
            }) else {
                continue;
            };
            let checkout = if xml {
                quick_xml::escape::unescape(raw)
                    .map_err(Error::other)?
                    .into_owned()
            } else {
                raw.to_owned()
            };
            if Path::new(&checkout).try_exists()? {
                if let Some(repo) = repair
                    && Path::new(&checkout).canonicalize()? == repo
                {
                    eprintln!(
                        "Preserving {}; see docs/software-updates.md#recover-an-older-schedule before the next scheduled update",
                        path.display()
                    );
                    continue 'files;
                }
                return Err(Error::other(format!(
                    "{} runs updates from {checkout}; apply from that checkout",
                    path.display()
                )));
            }
        }
        eprintln!("Review the stale updater at {}", path.display());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn manager_path(home: &Path, environment: &str) -> io::Result<std::ffi::OsString> {
    let current = environment
        .lines()
        .find_map(|s| s.strip_prefix("PATH="))
        .unwrap_or("/usr/local/bin:/usr/bin:/bin");
    let front = [
        ".local/share/mise/shims",
        ".local/libexec/dotfiles/bin",
        ".local/bin",
    ]
    .map(|name| home.join(name));
    let tail =
        std::env::split_paths(current).filter(|p| !p.as_os_str().is_empty() && !front.contains(p));
    std::env::join_paths(front.iter().cloned().chain(tail)).map_err(Error::other)
}

#[derive(Debug)]
pub(super) struct ServiceFailure {
    operation: &'static str,
    pub(super) status: std::process::ExitStatus,
}

impl std::fmt::Display for ServiceFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} failed: {}", self.operation, self.status)
    }
}

impl std::error::Error for ServiceFailure {}

fn require(cmd: &mut Command, operation: &'static str) -> io::Result<()> {
    let status = cmd
        .status()
        .map_err(|e| Error::new(e.kind(), format!("{operation}: {e}")))?;
    if !status.success() {
        return Err(Error::other(ServiceFailure { operation, status }));
    }
    Ok(())
}

impl Transaction {
    pub fn check_temporary_source(&self) -> io::Result<()> {
        self.check()?;
        temporary(&self.home)
    }

    pub fn converge_services(&self) -> io::Result<()> {
        self.check()?;
        if self.target == Selection::Agent || self.expected.recorded.is_none() {
            return Err(Error::other("services require a reserved human account"));
        }
        #[cfg(target_os = "macos")]
        {
            let uid = rustix::process::getuid().as_raw();
            if uid != 0 && matches!(self.target, Selection::Devbox | Selection::DevboxPersonal) {
                require(
                    Command::new("launchctl")
                        .args(["disable", &format!("gui/{uid}/com.apple.photoanalysisd")]),
                    "launchctl",
                )?;
                eprintln!("Photos analysis disabled; an existing process may remain until logout");
            }
        }
        #[cfg(target_os = "linux")]
        {
            let systemctl = |action: &str| {
                let mut cmd = Command::new("systemctl");
                cmd.args(["--user", action]);
                cmd
            };
            if let Ok(output) = systemctl("show-environment").output()
                && output.status.success()
            {
                let mut arg = std::ffi::OsString::from("PATH=");
                arg.push(manager_path(
                    &self.home,
                    &String::from_utf8(output.stdout)
                        .map_err(|_| Error::other("invalid manager environment"))?,
                )?);
                require(
                    &mut systemctl("daemon-reload"),
                    "systemctl --user daemon-reload",
                )?;
                require(
                    systemctl("set-environment").arg(arg),
                    "systemctl --user set-environment",
                )?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_source_respects_both_updaters() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let checkout = home.join("my checkout & co's");
        std::fs::create_dir(&checkout).unwrap();
        for (name, body) in [
            (
                ".config/systemd/user/dotfiles-software-update.service",
                format!(
                    "ExecStart=\"{}/dotfiles\" software-update -- topgrade",
                    checkout.display()
                ),
            ),
            (
                "Library/LaunchAgents/local.dotfiles.software-update.plist",
                format!(
                    "<string>{}/my checkout &amp; co&#39;s/dotfiles</string>\n<string>software-update</string>",
                    home.display()
                ),
            ),
            (
                ".config/systemd/user/dotfiles-software-update.service",
                format!(
                    "ExecStart=\"node\" \"{}/maintenance/run.ts\" software-update",
                    checkout.display()
                ),
            ),
            (
                "Library/LaunchAgents/local.dotfiles.software-update.plist",
                format!(
                    "<string>{}/my checkout &amp; co&#39;s/maintenance/run.ts</string>",
                    home.display()
                ),
            ),
        ] {
            let path = home.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &body).unwrap();
            assert!(temporary(home).is_err());
            inspect_updater(home, Some(&checkout.canonicalize().unwrap())).unwrap();
            assert!(inspect_updater(home, None).is_err());
            std::fs::remove_dir(&checkout).unwrap();
            temporary(home).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
            std::fs::remove_file(path).unwrap();
            std::fs::create_dir(&checkout).unwrap();
        }
    }

    #[test]
    fn manager_path_is_stable_and_keeps_other_entries() {
        let home = Path::new("/home/test");
        let once = manager_path(
            home,
            "FOO=bar\nPATH=/custom:/home/test/.local/bin::/usr/bin",
        )
        .unwrap();
        assert_eq!(
            once,
            "/home/test/.local/share/mise/shims:/home/test/.local/libexec/dotfiles/bin:/home/test/.local/bin:/custom:/usr/bin"
        );
        assert_eq!(
            once,
            manager_path(home, &format!("PATH={}", once.to_string_lossy())).unwrap()
        );
    }
}
