use super::{Finding, Format, Report};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path};

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
enum Severity {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Policy {
    version: u32,
    default_severity: Severity,
    failure_threshold: Severity,
    rules: BTreeMap<String, Severity>,
}

#[derive(Default, Serialize)]
pub(super) struct Counts {
    secret_scan_count: usize,
    secret_scan_finding_count: usize,
    secret_scan_rules: BTreeMap<String, usize>,
    secret_scan_severities: BTreeMap<Severity, usize>,
}

fn field<'a>(finding: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    finding.get(key)?.as_str().filter(|s| !s.is_empty())
}

fn under_var(path: &Path) -> Option<&Path> {
    path.strip_prefix("/private/var")
        .or_else(|_| path.strip_prefix("/var"))
        .ok()
}

fn locator<'a>(root: &Path, finding: &'a Map<String, Value>) -> Option<&'a str> {
    let file = field(finding, "SymlinkFile").or_else(|| field(finding, "File"))?;
    if !root.is_absolute() || file.chars().any(char::is_control) {
        return None;
    }
    // macOS temporary paths can appear with either spelling.
    let path = Path::new(file);
    let relative = path
        .strip_prefix(root)
        .ok()
        .or_else(|| under_var(path)?.strip_prefix(under_var(root)?).ok())?;
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return None;
    }
    relative.to_str()
}

impl Report<'_> {
    pub fn count_scanned(&mut self, files: usize) {
        self.scans.secret_scan_count += files;
    }

    /// `None` indicates an execution error. The caller supplies the checkout's
    /// gitleaks-policy.json and the report file, separate from process output.
    pub fn local_scan(
        &mut self,
        root: &Path,
        files: usize,
        policy: &[u8],
        gitleaks: Option<i32>,
        report: &[u8],
        trufflehog: Option<i32>,
    ) -> io::Result<()> {
        use Finding::*;
        if files == 0 {
            return self.finding(
                Warn,
                "no readable local config files found for gitleaks secret scan",
            );
        }
        self.count_scanned(files);
        let (Result::Ok(policy), Result::Ok(findings)) = (
            serde_json::from_slice::<Policy>(policy),
            serde_json::from_slice::<Vec<Map<String, Value>>>(report),
        ) else {
            return self.finding(
                Fail,
                "local secret scan could not stage or classify files safely",
            );
        };
        if policy.version != 1 {
            return self.finding(Fail, "invalid Gitleaks policy version");
        }

        match (gitleaks, findings.is_empty()) {
            (Some(0), true) | (Some(183), false) => {}
            (Some(0), false) => {
                self.finding(Fail, "gitleaks exit status disagrees with its report")?
            }
            (Some(183), true) => {
                self.finding(Fail, "gitleaks reported leaks without usable findings")?
            }
            _ => self.finding(Fail, "gitleaks local config scan did not complete")?,
        }
        if findings.is_empty() {
            if gitleaks == Some(0) {
                self.finding(
                    Ok,
                    &format!("gitleaks found no leaks in {files} local config files"),
                )?;
            } else {
                self.finding(Fail, "gitleaks local config scan failed")?;
            }
        } else {
            let mut failed = false;
            self.scans.secret_scan_finding_count += findings.len();
            for finding in findings {
                let rule = field(&finding, "RuleID")
                    .filter(|id| {
                        id.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                    })
                    .unwrap_or("unknown");
                let severity = policy
                    .rules
                    .get(rule)
                    .copied()
                    .unwrap_or(policy.default_severity);
                failed |= severity >= policy.failure_threshold;
                *self
                    .scans
                    .secret_scan_rules
                    .entry(rule.to_owned())
                    .or_default() += 1;
                *self
                    .scans
                    .secret_scan_severities
                    .entry(severity)
                    .or_default() += 1;
                if self.format == Format::Text {
                    let path = locator(root, &finding).unwrap_or("unknown");
                    writeln!(self.stderr, "finding rule={rule} path={path}")?;
                }
            }
            if failed {
                self.finding(
                    Fail,
                    "gitleaks reported findings at or above the failure threshold",
                )?;
            } else {
                self.finding(
                    Warn,
                    "gitleaks reported findings below the failure threshold",
                )?;
            }
        }
        match trufflehog {
            Some(0) => self.finding(
                Ok,
                &format!("trufflehog found no verified leaks in {files} local config files"),
            ),
            Some(183) => self.finding(
                Fail,
                "trufflehog reported verified leaks in local config files",
            ),
            _ => self.finding(Fail, "trufflehog local config scan failed"),
        }
    }
}
