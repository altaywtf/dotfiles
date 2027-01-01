use crate::ownership::Harness;
use std::io::{self, Error, Read, Seek};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;
use wait_timeout::ChildExt;
mod checkouts;
mod grok;
mod mcps;
mod opencode;
pub use opencode::PluginMode;
mod plugins;
mod rules;

pub struct Clients {
    pub claude: Option<PathBuf>,
    pub codex: Option<PathBuf>,
    pub opencode: bool,
    pub grok: bool,
}

pub(crate) struct Reply {
    pub(crate) code: Option<i32>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl Clients {
    fn available(&self) -> Vec<Harness> {
        let mut result = Vec::new();
        if self.claude.is_some() {
            result.push(Harness::Claude);
        }
        if self.codex.is_some() {
            result.push(Harness::Codex);
        }
        if self.opencode {
            result.push(Harness::Opencode);
        }
        if self.grok {
            result.push(Harness::Grok);
        }
        result
    }

    fn run(&self, h: Harness, args: &[&str]) -> io::Result<Reply> {
        let binary = match h {
            Harness::Claude => self.claude.as_ref(),
            Harness::Codex => self.codex.as_ref(),
            Harness::Opencode | Harness::Grok => None,
        }
        .ok_or_else(|| Error::other("Missing agent client"))?;
        execute(binary, args, &format!("{h:?}"))
    }
}

impl Reply {
    fn failure(&self, action: &str) -> Error {
        let code = self
            .code
            .map_or_else(|| "signal".into(), |code| code.to_string());
        // Either stream may contain credentials. Never echo arbitrary client text.
        let diagnostic = format!("{}\n{}", self.stderr, self.stdout).to_ascii_lowercase();
        let reason = [
            "repository not found",
            "permission denied",
            "authentication failed",
            "connection refused",
            "timed out",
            "not installed",
            "not found",
            "conflict",
            "install failed",
            "upgrade failed",
            "stale cache locked",
            "unavailable",
            "add failed",
            "remove failed",
        ]
        .into_iter()
        .find(|reason| diagnostic.contains(reason))
        .unwrap_or("client command failed");
        let detail = if diagnostic.contains("token=") {
            "; token=[REDACTED]"
        } else {
            ""
        };
        Error::other(format!("{action} (exit {code}): {reason}{detail}"))
    }
}

fn report(
    mut failures: Vec<String>,
    results: impl IntoIterator<Item = io::Result<()>>,
) -> io::Result<()> {
    failures.extend(
        results
            .into_iter()
            .filter_map(|r| r.err().map(|e| e.to_string())),
    );
    if failures.is_empty() {
        Ok(())
    } else {
        Err(Error::other(failures.join("\n")))
    }
}

pub(crate) fn recall(binary: &std::path::Path, target: &str) -> io::Result<()> {
    let reply = execute(binary, &["skill", target, "--install"], "recall")?;
    if reply.code != Some(0) {
        return Err(reply.failure(&format!("recall skill {target}")));
    }
    Ok(())
}

fn execute(binary: &std::path::Path, args: &[&str], label: &str) -> io::Result<Reply> {
    capture(Command::new(binary).args(args), label)
}

pub(crate) fn capture(command: &mut Command, label: &str) -> io::Result<Reply> {
    capture_for(command, label, Duration::from_secs(120))
}

pub(crate) fn capture_for(
    command: &mut Command,
    label: &str,
    timeout: Duration,
) -> io::Result<Reply> {
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?)
        .spawn()?;
    let status = match child.wait_timeout(timeout) {
        Ok(Some(status)) => status,
        result => {
            let _ = child.kill();
            child.wait()?;
            result?;
            return Err(Error::new(
                io::ErrorKind::TimedOut,
                format!("{label} command timed out"),
            ));
        }
    };
    let read = |f: &mut std::fs::File| -> io::Result<String> {
        f.rewind()?;
        let mut bytes = Vec::new();
        f.take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(Error::other(format!("{label} output too large")));
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    Ok(Reply {
        code: status.code(),
        stdout: read(&mut stdout)?,
        stderr: read(&mut stderr)?,
    })
}

#[test]
fn stalled_inventory_is_reaped_even_when_it_ignores_termination() {
    let tmp = tempfile::tempdir().unwrap();
    let mut command = Command::new("/bin/sh");
    command
        .current_dir(tmp.path())
        .env_clear()
        .args(["-c", "trap '' TERM; echo $$ > pid; exec /bin/sleep 3"]);
    let error = capture_for(&mut command, "plugin inventory", Duration::from_millis(300))
        .err()
        .expect("inventory returned");
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(
        error
            .to_string()
            .contains("plugin inventory command timed out")
    );
    let pid = std::fs::read_to_string(tmp.path().join("pid")).unwrap();
    assert!(
        !Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .output()
            .unwrap()
            .status
            .success()
    );
}
