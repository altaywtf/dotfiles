//! Read-only security checks. Keep command output separate from public reports.
mod command;
mod host;
mod local;
mod repo;
use serde::Serialize;
use std::io::{self, Write};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

mod secrets;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    Json,
}

#[derive(Clone, Copy)]
pub enum Finding {
    Ok,
    Warn,
    Fail,
}

#[derive(Serialize, Default)]
pub struct HostStats<'a> {
    pub lynis_version: &'a str,
    pub hardening_index: u32,
    pub tests_performed: u32,
    pub lynis_warnings: usize,
    pub lynis_suggestions: usize,
    pub privileged: bool,
}

pub enum Scope<'a> {
    Workstation,
    Devbox { user: &'a str, devbox_user: &'a str },
    Repo { mscp: bool },
    Host(HostStats<'a>),
}

pub struct Report<'a> {
    format: Format,
    stdout: &'a mut dyn Write,
    stderr: &'a mut dyn Write,
    failed: usize,
    warnings: usize,
    scans: secrets::Counts,
}

impl<'a> Report<'a> {
    pub fn new(format: Format, stdout: &'a mut dyn Write, stderr: &'a mut dyn Write) -> Self {
        Self {
            format,
            stdout,
            stderr,
            failed: 0,
            warnings: 0,
            scans: Default::default(),
        }
    }

    pub fn section(&mut self, title: &str) -> io::Result<()> {
        if self.format == Format::Text {
            writeln!(self.stdout, "\n## {title}")?;
        }
        Ok(())
    }

    /// Messages are caller-authored descriptions, never raw tool output.
    pub fn finding(&mut self, finding: Finding, message: &str) -> io::Result<()> {
        let (stream, prefix) = match finding {
            Finding::Ok => (&mut self.stdout, "ok"),
            Finding::Warn => {
                self.warnings += 1;
                (&mut self.stderr, "warn")
            }
            Finding::Fail => {
                self.failed += 1;
                (&mut self.stderr, "FAILED:")
            }
        };
        if self.format == Format::Text {
            // Paths and configured include names can contain terminal controls or newlines.
            let message = message.replace(char::is_control, "�");
            writeln!(stream, "{prefix} {message}")?;
        }
        Ok(())
    }

    pub fn finish(self, scope: Scope<'_>) -> io::Result<u8> {
        let (audit, label) = match scope {
            Scope::Workstation => ("workstation-security", "workstation security audit summary"),
            Scope::Devbox { .. } => ("devbox-security", "devbox security audit summary"),
            Scope::Repo { .. } => ("repo-security", "security audit summary"),
            Scope::Host(_) => ("host-security", "host security audit summary"),
        };
        let failed = self.failed;
        let warnings = self.warnings;
        if self.format == Format::Text {
            writeln!(
                self.stdout,
                "\n{label}: {failed} failed, {warnings} warnings"
            )?;
        } else {
            let status = if failed > 0 {
                "fail"
            } else if warnings > 0 {
                "warn"
            } else {
                "pass"
            };
            let mut summary = match scope {
                Scope::Workstation => serde_json::to_value(self.scans)?,
                Scope::Devbox { user, devbox_user } => {
                    let mut fields = serde_json::to_value(self.scans)?;
                    fields["user"] = user.into();
                    fields["devbox_user"] = devbox_user.into();
                    fields
                }
                Scope::Repo { mscp } => serde_json::json!({
                    "mscp": if mscp { "enabled" } else { "skipped" }
                }),
                Scope::Host(stats) => serde_json::to_value(stats)?,
            };
            summary["audit"] = audit.into();
            summary["status"] = status.into();
            summary["failed"] = failed.into();
            summary["warnings"] = warnings.into();
            writeln!(self.stdout, "{summary}")?;
        }
        Ok(u8::from(failed > 0))
    }
}

fn variable(key: &str) -> Option<String> {
    env::var(key).ok().filter(|v| !v.is_empty())
}
fn scratch() -> io::Result<tempfile::TempDir> {
    let root = env::temp_dir();
    fs::create_dir_all(&root)?;
    tempfile::Builder::new()
        .prefix("dotfiles-audit.")
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir_in(root)
}

const USAGE: &str = "Usage: dotfiles audit <scope> [--json | --format text|json]
  repo [--skip-mscp] [--mscp-dir PATH] [--mscp-baseline NAME] [--mscp-script PATH] [--allow-sudo-prompt]
  host [--min-hardening-index N] [--keep-artifacts DIR] [--allow-sudo-prompt]
  workstation
  devbox [--config PATH]";

struct Context<'a> {
    home: &'a Path,
    repo: &'a Path,
    system: &'a Path,
    root: bool,
}

fn handle(
    ctx: &Context<'_>,
    args: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> io::Result<u8> {
    let mut args = args.iter().map(String::as_str);
    let scope = args.next().unwrap_or("");
    let mut host = host::Options::default();
    let mut repo = repo::Options::new(ctx.home);
    let mut config = None;
    let mut format = Format::Text;
    let usage = || io::Error::from(io::ErrorKind::InvalidInput);
    if matches!(scope, "--help" | "-h") {
        writeln!(out, "{USAGE}")?;
        return Ok(0);
    }
    while let Some(arg) = args.next() {
        let (key, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        let mut value = || {
            inline
                .or_else(|| args.next())
                .filter(|v| !v.is_empty() && !v.starts_with('-'))
                .ok_or_else(usage)
        };
        match (scope, key) {
            (_, "--help" | "-h") if inline.is_none() => {
                writeln!(out, "{USAGE}")?;
                return Ok(0);
            }
            (_, "--json") if inline.is_none() => format = Format::Json,
            (_, "--format") => {
                format = match value()? {
                    "text" => Format::Text,
                    "json" => Format::Json,
                    _ => return Err(usage()),
                }
            }
            ("host", "--min-hardening-index") => {
                let s = value()?;
                if !s.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(usage());
                }
                host.minimum = Some(s.parse().map_err(|_| usage())?);
            }
            ("host", "--keep-artifacts") => host.keep = Some(value()?.into()),
            ("host", "--allow-sudo-prompt") if inline.is_none() => host.prompt = true,
            ("repo", "--skip-mscp") if inline.is_none() => repo.enabled = false,
            ("repo", "--allow-sudo-prompt") if inline.is_none() => repo.prompt = true,
            ("repo", "--mscp-dir") => repo.dir = value()?.into(),
            ("repo", "--mscp-script") => repo.script = Some(value()?.into()),
            ("repo", "--mscp-baseline") => repo.baseline = value()?.into(),
            ("devbox", "--config") => config = Some(PathBuf::from(value()?)),
            _ => return Err(usage()),
        }
    }
    if !ctx.home.is_absolute() {
        return Err(usage());
    }
    let report = Report::new(format, out, err);
    match scope {
        "host" => host::run(report, host, ctx.root),
        "repo" => repo::run(report, ctx.repo, repo, ctx.root),
        "workstation" => local::run(report, ctx, None),
        "devbox" => {
            let Ok(crate::State {
                recorded: Some(profile),
                pending: None,
            }) = crate::inspect(ctx.home)
            else {
                writeln!(report.stderr, "audit requires a safe, settled profile")?;
                return Ok(3);
            };
            let path = config
                .or_else(|| variable("DEVBOX_CONFIG").map(PathBuf::from))
                .unwrap_or_else(|| ctx.home.join(".config/dotfiles/devbox.env"));
            local::run(report, ctx, Some((profile, path)))
        }
        _ => Err(usage()),
    }
}

/// Called from the checkout root. A failed audit still emits a summary on stdout.
pub fn run(home: &Path, args: &[String]) -> Result<String, (u8, String)> {
    let repo = env::current_dir().map_err(|_| (1, "cannot locate checkout".into()))?;
    let ctx = Context {
        home,
        repo: &repo,
        system: Path::new("/"),
        root: rustix::process::getuid().is_root(),
    };
    let mut out = Vec::new();
    let code = handle(&ctx, args, &mut out, &mut io::stderr()).map_err(|e| {
        if e.kind() == io::ErrorKind::InvalidInput {
            (2, USAGE.into())
        } else {
            (1, "cannot complete audit".into())
        }
    })?;
    if code != 0 {
        io::stdout()
            .write_all(&out)
            .map_err(|_| (1, "cannot write audit summary".into()))?;
        return Err((code, String::new()));
    }
    Ok(String::from_utf8_lossy(&out)
        .trim_end_matches('\n')
        .to_owned())
}
#[cfg(test)]
mod adapters;
