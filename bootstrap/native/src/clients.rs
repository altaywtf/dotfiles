use crate::ownership::Harness;
use std::io::{self, Error, Read, Seek};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;
use wait_timeout::ChildExt;
mod mcps;
mod opencode;
mod plugins;
mod rules;

pub struct Clients {
    pub claude: Option<PathBuf>,
    pub codex: Option<PathBuf>,
    pub opencode: bool,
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
        result
    }

    fn run(&self, h: Harness, args: &[&str]) -> io::Result<Reply> {
        let binary = match h {
            Harness::Claude => self.claude.as_ref(),
            Harness::Codex => self.codex.as_ref(),
            Harness::Opencode => None,
        }
        .ok_or_else(|| Error::other("Missing agent client"))?;
        execute(binary, args, &format!("{h:?}"))
    }
}

pub(crate) fn recall(binary: &std::path::Path, target: &str) -> io::Result<()> {
    let reply = execute(binary, &["skill", target, "--install"], "recall")?;
    if reply.code != Some(0) {
        let code = reply
            .code
            .map_or_else(|| "signal".into(), |code| code.to_string());
        // Only report known reasons; either stream may contain credentials.
        let reason = ["conflict", "permission denied", "not found"]
            .into_iter()
            .find(|reason| reply.stdout.contains(reason) || reply.stderr.contains(reason))
            .unwrap_or("installation failed");
        let detail = if reply.stderr.contains("token=") {
            "; token=[REDACTED]"
        } else {
            ""
        };
        return Err(Error::other(format!(
            "recall skill {target} (exit {code}): {reason}{detail}"
        )));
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
