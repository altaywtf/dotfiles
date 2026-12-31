use crate::{
    Selection, catalog,
    clients::{Reply, capture_for},
    inspect,
    ownership::Harness,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

mod harness;
mod opencode;
mod service;
mod skills;
#[cfg(test)]
mod tests;

const USAGE: &str = "Usage: ./dotfiles agents doctor [--profile PROFILE] [--json]

Check the local agent environment and managed MCP connections.
Exit 1 on failures or missing logins; unknown states are informational.";
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Serialize, PartialEq, Eq, Clone, Copy, Debug)]
#[serde(rename_all = "snake_case")]
enum Status {
    Ok,
    NeedsLogin,
    Unknown,
    Failed,
}

#[derive(Serialize, Debug)]
struct Finding {
    harness: Harness,
    check: String,
    status: Status,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair: Option<String>,
}

fn row(harness: Harness, check: &str, status: Status, detail: impl Into<String>) -> Finding {
    Finding {
        harness,
        check: check.into(),
        status,
        detail: detail.into(),
        repair: None,
    }
}

impl Finding {
    fn repair(mut self, repair: impl Into<String>) -> Self {
        self.repair = Some(repair.into());
        self
    }

    fn failed(&self) -> bool {
        matches!(self.status, Status::NeedsLogin | Status::Failed)
    }
}

fn label(h: Harness) -> &'static str {
    match h {
        Harness::Claude => "Claude Code",
        Harness::Codex => "Codex",
        Harness::Opencode => "OpenCode",
        Harness::Grok => "Grok",
    }
}

#[derive(Serialize)]
struct Report {
    profile: Selection,
    findings: Vec<Finding>,
    failed: usize,
    unverified: usize,
}

impl Report {
    fn new(profile: Selection, findings: Vec<Finding>) -> Self {
        let failed = findings.iter().filter(|r| r.failed()).count();
        let unverified = findings
            .iter()
            .filter(|r| r.status == Status::Unknown)
            .count();
        Self {
            profile,
            findings,
            failed,
            unverified,
        }
    }

    fn render(&self, json: bool) -> String {
        if json {
            return serde_json::to_string(self).expect("serializable doctor report");
        }
        let mut lines = vec![format!("Profile: {}", self.profile.name())];
        for r in &self.findings {
            let mark = match r.status {
                Status::Ok => "ok",
                Status::NeedsLogin => "LOGIN",
                Status::Unknown => "?",
                Status::Failed => "FAIL",
            };
            lines.push(format!(
                "{mark:<5} {}: {} - {}",
                label(r.harness),
                r.check,
                r.detail
            ));
            if r.failed()
                && let Some(repair) = &r.repair
            {
                lines.push(format!("      repair: {repair}"));
            }
        }
        lines.push(format!(
            "{} need attention; {} unverified.",
            self.failed, self.unverified
        ));
        lines.join("\n")
    }
}

struct Runtime<'a> {
    home: &'a Path,
    config: PathBuf,
    claude_dir: PathBuf,
    path: Vec<PathBuf>,
    remote_mac: bool,
}

fn executable(path: &Path) -> bool {
    path.is_file() && rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
}

impl Runtime<'_> {
    fn find(&self, name: &str) -> Option<PathBuf> {
        self.path
            .iter()
            .map(|p| p.join(name))
            .find(|p| executable(p))
    }

    fn command(&self, path: &Path, args: &[&str]) -> Command {
        #[cfg(not(test))]
        let mut cmd = Command::new(path);
        #[cfg(test)]
        let mut cmd = if path.starts_with(self.home) && executable(path) {
            let mut shell = Command::new("/bin/sh");
            shell.arg(path);
            shell
        } else {
            Command::new(path)
        };
        cmd.current_dir(self.home).env("HOME", self.home).args(args);
        #[cfg(test)]
        cmd.env_clear()
            .env("HOME", self.home)
            .env("PATH", self.home);
        cmd
    }

    fn probe(&self, path: &Path, args: &[&str]) -> Reply {
        capture(&mut self.command(path, args))
    }
}

fn capture(cmd: &mut Command) -> Reply {
    capture_for(cmd, "doctor", TIMEOUT).unwrap_or_else(|_| Reply {
        code: None,
        stdout: String::new(),
        stderr: String::new(),
    })
}

fn json(reply: &Reply) -> Value {
    serde_json::from_str(&reply.stdout).unwrap_or_default()
}

fn profile(home: &Path, expected: Option<&str>) -> Result<Selection, u8> {
    let expected = expected
        .map(|name| serde_json::from_value::<Selection>(name.into()))
        .transpose()
        .map_err(|_| 2)?;
    let state = inspect(home).map_err(|_| 3)?;
    let saved = state.recorded.ok_or(3)?;
    if state.pending.is_some()
        || expected.is_some_and(|e| e != saved)
        || env::var_os("DOTFILES_PROFILE_RUN").is_some_and(|s| !s.is_empty())
    {
        return Err(3);
    }
    Ok(saved)
}

fn diagnose(rt: &Runtime, repo: &Path, expected: Option<&str>) -> Result<Report, u8> {
    let profile = profile(rt.home, expected)?;
    let catalog = catalog::load(repo, rt.home, profile).map_err(|_| 1)?;
    let mut rows = opencode::findings(rt, repo, profile, &catalog.plugins);
    harness::collect(rt, &catalog.mcps.entries, &mut rows);
    Ok(Report::new(profile, rows))
}

pub fn run(home: &Path, args: &[String]) -> Result<String, (u8, String)> {
    let json = args.iter().any(|s| s == "--json");
    let mut args = args.iter().map(String::as_str).filter(|s| *s != "--json");
    let mut expected = None;
    while let Some(arg) = args.next() {
        match arg {
            "-h" | "--help" => return Ok(USAGE.into()),
            "--profile" if expected.is_some() => {
                return Err((2, format!("{USAGE}\n--profile may be provided only once")));
            }
            "--profile" => {
                expected = Some(
                    args.next()
                        .ok_or_else(|| (2, format!("{USAGE}\n--profile requires a value")))?,
                )
            }
            _ => return Err((2, format!("{USAGE}\nUnknown argument: {arg}"))),
        }
    }
    let directory = |key: &str, default: PathBuf| {
        env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or(default)
    };
    let rt = Runtime {
        home,
        config: directory("XDG_CONFIG_HOME", home.join(".config")),
        claude_dir: directory("CLAUDE_CONFIG_DIR", home.into()),
        path: env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .filter(|p| p.is_absolute())
            .collect(),
        remote_mac: cfg!(target_os = "macos")
            && env::var_os("SSH_CONNECTION").is_some_and(|v| !v.is_empty()),
    };
    let (code, output) = match diagnose(&rt, Path::new("."), expected) {
        Ok(report) if report.failed == 0 => return Ok(report.render(json)),
        Ok(report) => (1, report.render(json)),
        Err(code) if json => (
            code,
            r#"{"error":"Cannot load agent configuration","failed":1}"#.into(),
        ),
        Err(code) => {
            return Err((
                code,
                "Cannot load agent configuration. Check the active profile and manifests.".into(),
            ));
        }
    };
    println!("{output}");
    Err((code, String::new()))
}
