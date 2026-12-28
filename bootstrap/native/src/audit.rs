//! Audit reporting only. Process adapters supply exit codes and report bytes,
//! never scanner stdout, stderr or exception messages.
use serde::Serialize;
use std::io::{self, Write};

mod secrets;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    Json,
}

pub enum Finding {
    Ok,
    Warn,
    Fail,
}

#[derive(Serialize)]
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
