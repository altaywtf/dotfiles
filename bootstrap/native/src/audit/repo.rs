use super::{
    Finding::{Fail, Ok as Pass, Warn},
    Report, Scope,
    command::{execute, query, scan},
};
use serde::Deserialize;
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
    process::Command,
    time::Duration,
};

pub(super) struct Options {
    pub enabled: bool,
    pub prompt: bool,
    pub dir: PathBuf,
    pub baseline: String,
    pub script: Option<PathBuf>,
}

impl Options {
    pub fn new(home: &Path) -> Self {
        Self {
            enabled: true,
            prompt: false,
            dir: super::variable("MSCP_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("projects/security/macos_security")),
            baseline: super::variable("MSCP_BASELINE")
                .unwrap_or_else(|| "800-53r5_moderate".into()),
            script: super::variable("MSCP_SCRIPT").map(PathBuf::from),
        }
    }
}

#[derive(Deserialize, PartialEq)]
struct Location {
    commit: String,
    file: String,
    line: u64,
}
#[derive(Deserialize)]
struct Exception {
    #[serde(flatten)]
    location: Location,
    detector: String,
    reason: String,
}
#[derive(Deserialize)]
struct Allowlist {
    version: u32,
    findings: Vec<Exception>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Finding {
    detector_name: String,
    verified: bool,
    source_metadata: serde_json::Value,
}

fn valid_path(file: &str) -> bool {
    !file.is_empty()
        && Path::new(file)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}
impl Location {
    fn valid(&self) -> bool {
        self.commit.len() == 40
            && self.commit.bytes().all(|b| b.is_ascii_hexdigit())
            && self.line > 0
            && valid_path(&self.file)
            && !self.file.chars().any(char::is_control)
    }
}

fn classify(output: &str, policy: &[u8]) -> io::Result<(usize, Vec<String>)> {
    let allow: Allowlist = serde_json::from_slice(policy)?;
    if allow.version != 1
        || allow
            .findings
            .iter()
            .any(|x| !x.location.valid() || x.reason.trim().is_empty() || x.detector.is_empty())
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut unexpected = Vec::new();
    let mut allowed = 0;
    for line in output.lines().filter(|s| !s.trim().is_empty()) {
        let f: Finding = serde_json::from_str(line)?;
        let loc: Location = serde_json::from_value(f.source_metadata["Data"]["Git"].clone())?;
        let detector = f.detector_name;
        if !loc.valid()
            || detector.is_empty()
            || !detector
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_- .".contains(&c))
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if !f.verified
            && allow
                .findings
                .iter()
                .any(|x| x.location == loc && x.detector == detector)
        {
            allowed += 1;
        } else {
            let verified = if f.verified { " (verified)" } else { "" };
            unexpected.push(format!(
                "{detector}{verified} {}:{} in {}",
                loc.file,
                loc.line,
                &loc.commit[..12]
            ));
        }
    }
    Ok((allowed, unexpected))
}

fn scanner(report: &mut Report<'_>, command: &mut Command, name: &str) -> io::Result<()> {
    match scan(command) {
        Ok(Some(0)) => report.finding(Pass, &format!("{name} found no leaks")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            report.finding(Warn, &format!("{name} is not installed"))
        }
        _ => report.finding(Fail, &format!("{name} reported possible leaks or failed")),
    }
}

fn git(root: &Path, args: &[&str]) -> io::Result<String> {
    let out = query(Command::new("git").arg("-C").arg(root).args(args))?;
    if out.code != Some(0) {
        return Err(io::Error::other("git failed"));
    }
    Ok(out.stdout)
}

fn linked_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let output = git(
        root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )?;
    if !output.is_empty() && !output.ends_with('\0') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut paths = Vec::new();
    for entry in output.split_terminator('\0') {
        if !valid_path(entry) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let file = root.join(entry);
        if file.try_exists()? {
            paths.push(file);
        }
    }
    Ok(paths)
}

fn history(report: &mut Report<'_>, root: &Path) -> io::Result<()> {
    let linked = !root.join(".git").is_dir();
    let source = if linked {
        let list = git(root, &["worktree", "list", "--porcelain", "-z"])?;
        let path = list
            .split('\0')
            .next()
            .and_then(|s| s.strip_prefix("worktree "))
            .map(Path::new)
            .filter(|p| p.is_absolute() && p.join(".git").exists())
            .ok_or(io::ErrorKind::InvalidData)?;
        path.to_owned()
    } else {
        root.to_owned()
    };
    let url = url::Url::from_directory_path(source).map_err(|_| io::ErrorKind::InvalidInput)?;
    let result = execute(
        Command::new("trufflehog").args([
            "git",
            url.as_str(),
            "--no-update",
            "--results=verified,unknown",
            "--json",
        ]),
        true,
        Duration::from_secs(600),
    );
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return report.finding(Warn, "trufflehog is not installed");
        }
        Ok(out) if out.code == Some(0) => {
            let parsed = fs::read(root.join("audit/secrets/trufflehog-allowlist.json"))
                .and_then(|policy| classify(&out.stdout, &policy));
            match parsed {
                Err(_) => report.finding(Fail, "cannot read trufflehog findings or allowlist")?,
                Ok((n, unexpected)) if unexpected.is_empty() => report.finding(
                    Pass,
                    &format!("trufflehog found no verified or unknown leaks ({n} allowlisted)"),
                )?,
                Ok((_, unexpected)) => {
                    for item in unexpected {
                        report.finding(Fail, &format!("trufflehog finding: {item}"))?;
                    }
                }
            }
        }
        _ => report.finding(Fail, "trufflehog history scan failed")?,
    }
    if linked {
        let files = linked_files(root)?;
        if !files.is_empty() {
            scanner(
                report,
                Command::new("trufflehog")
                    .arg("filesystem")
                    .args(files)
                    .args([
                        "--no-update",
                        "--results=verified,unknown",
                        "--fail",
                        "--force-skip-binaries",
                        "--force-skip-archives",
                    ]),
                "trufflehog linked worktree scan",
            )?;
        }
    }
    Ok(())
}

fn platform(version: &str) -> Option<String> {
    let major = version.trim().split('.').next()?;
    (!major.is_empty() && major.bytes().all(|b| b.is_ascii_digit())).then(|| format!("{major}.0"))
}
fn compliance(report: &mut Report<'_>, options: Options, root: bool) -> io::Result<()> {
    if !options.enabled {
        return report.finding(Pass, "mSCP audit skipped");
    }
    if !options.dir.join(".git").exists() {
        report.finding(Warn, "mSCP checkout missing")?;
        return report.finding(
            Warn,
            "generate a compliance script as described in docs/security-audits.md",
        );
    }
    let version = query(Command::new("sw_vers").arg("-productVersion"))
        .ok()
        .filter(|o| o.code == Some(0))
        .and_then(|o| platform(&o.stdout));
    if version.is_none() {
        report.finding(Warn, "cannot determine macOS version")?;
    }
    let Some(script) = options.script.or_else(|| {
        let artifact = format!("{}_macos_{}", options.baseline, version?);
        Some(
            options
                .dir
                .join("build")
                .join(&artifact)
                .join(format!("{artifact}_compliance.sh")),
        )
    }) else {
        return report.finding(Warn, "pass --mscp-script to select a compliance script");
    };
    let Ok(script) = script.canonicalize() else {
        report.finding(Warn, "generated mSCP compliance script missing")?;
        return report.finding(
            Warn,
            "see docs/security-audits.md for generation instructions",
        );
    };
    if !script
        .metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    {
        return report.finding(Warn, "mSCP script is not executable");
    }
    let mut cmd = if root {
        Command::new("zsh")
    } else {
        let mut sudo = Command::new("sudo");
        if !options.prompt {
            if !matches!(query(Command::new("sudo").args(["-n","true"])),Ok(o) if o.code==Some(0)) {
                return report.finding(Warn, "mSCP needs sudo; rerun with --allow-sudo-prompt");
            }
            sudo.arg("-n");
        }
        sudo.arg("zsh");
        sudo
    };
    if matches!(scan(cmd.arg(script).arg("--check")), Ok(Some(0))) {
        report.finding(Pass, "mSCP check passed")
    } else {
        report.finding(Fail, "mSCP check failed")
    }
}

pub(super) fn run(
    mut report: Report<'_>,
    repo: &Path,
    options: Options,
    root: bool,
) -> io::Result<u8> {
    report.section("repository secret scan")?;
    scanner(
        &mut report,
        Command::new("gitleaks")
            .args(["detect", "--source"])
            .arg(repo)
            .args([
                "--log-opts=HEAD --branches --remotes --tags",
                "--redact",
                "--verbose",
            ]),
        "gitleaks",
    )?;
    if history(&mut report, repo).is_err() {
        report.finding(
            Fail,
            "cannot inspect repository or list linked worktree files",
        )?;
    }
    report.section("macOS compliance baseline")?;
    let mscp = options.enabled;
    compliance(&mut report, options, root)?;
    report.finish(Scope::Repo { mscp })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_exact_unverified_exceptions() {
        let a = "a".repeat(40);
        let policy=json!({"version":1,"findings":[{"commit":a,"file":"a.test.ts","line":7,"detector":"URI","reason":"fixture"}]}).to_string();
        let item = |commit: &str, verified: bool| {
            json!({"SourceMetadata":{"Data":{"Git":{"commit":commit,"file":"a.test.ts","line":7}}},"DetectorName":"URI","Verified":verified,"Raw":"hidden"}).to_string()
        };
        let one = item(&a, false);
        let lines = [
            one.clone(),
            item(&a, true),
            item(&"b".repeat(40), false),
            String::new(),
        ]
        .join("\n");
        let (allowed, unexpected) = classify(&lines, policy.as_bytes()).unwrap();
        assert_eq!(allowed, 1);
        assert_eq!(
            unexpected,
            [
                "URI (verified) a.test.ts:7 in aaaaaaaaaaaa",
                "URI a.test.ts:7 in bbbbbbbbbbbb"
            ]
        );
        for changed in [
            one.replace("a.test.ts", "b.test.ts"),
            one.replace(":7", ":8"),
            one.replace("URI", "other"),
        ] {
            assert_eq!(classify(&changed, policy.as_bytes()).unwrap().0, 0);
        }
        for invalid in [
            "[]",
            "{",
            "null",
            r#"{"SourceMetadata":[],"DetectorName":"URI","Verified":false}"#,
        ] {
            assert!(classify(invalid, policy.as_bytes()).is_err());
        }
        for invalid in ["{}", r#"{"version":2,"findings":[]}"#] {
            assert!(classify("", invalid.as_bytes()).is_err());
        }
    }
    #[test]
    fn platform_mapping() {
        assert_eq!(platform("14.7.7").as_deref(), Some("14.0"));
        assert_eq!(platform("unknown"), None);
    }
}
