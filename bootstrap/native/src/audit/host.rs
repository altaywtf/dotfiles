use super::{
    Finding::{Fail, Ok as Pass, Warn},
    Format, HostStats, Report, Scope,
    command::{query, scan},
};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Default)]
pub(super) struct Options {
    pub prompt: bool,
    pub minimum: Option<u32>,
    pub keep: Option<PathBuf>,
}

fn keep(source: &Path, destination: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(destination)?;
    let info = destination.symlink_metadata()?;
    if !info.is_dir()
        || info.mode() & 0o077 != 0
        || info.uid() != rustix::process::getuid().as_raw()
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    for name in ["lynis-report.dat", "lynis.log"] {
        let input = source.join(name);
        if !input.symlink_metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut output = tempfile::NamedTempFile::new_in(destination)?;
        io::copy(&mut fs::File::open(input)?, &mut output)?;
        output.persist_noclobber(destination.join(name))?;
    }
    Ok(())
}

fn parse(data: &str, privileged: bool) -> Option<HostStats<'_>> {
    let field = |key: &str| {
        let mut values = data.lines().filter_map(|s| s.strip_prefix(key));
        let first = values.next()?;
        values.next().is_none().then_some(first)
    };
    let version = field("lynis_version=")?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if version.len() > 32 || !version.contains('.') || !version.split('.').all(digits) {
        return None;
    }
    let index = field("hardening_index=")?.parse().ok()?;
    let tests = field("lynis_tests_done=")?.parse().ok()?;
    if index > 100 || tests == 0 {
        return None;
    }
    let count = |key: &str| data.lines().filter(|s| s.starts_with(key)).count();
    Some(HostStats {
        lynis_version: version,
        hardening_index: index,
        tests_performed: tests,
        lynis_warnings: count("warning[]="),
        lynis_suggestions: count("suggestion[]="),
        privileged,
    })
}

pub(super) fn run(mut report: Report<'_>, options: Options, root: bool) -> io::Result<u8> {
    report.section("host security audit")?;
    let mut stats = HostStats::default();
    let mut data = String::new();
    let result = (|| -> io::Result<()> {
        if options.prompt
            && !root
            && !matches!(query(Command::new("lynis").arg("--version")), Ok(o) if o.code == Some(0))
        {
            return report.finding(Fail, "lynis is unavailable");
        }
        let dir = super::scratch()?;
        let file = dir.path().join("lynis-report.dat");
        let log = dir.path().join("lynis.log");
        for path in [&file, &log] {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)?;
        }
        let mut cmd = if options.prompt && !root {
            let mut sudo = Command::new("sudo");
            sudo.arg("lynis");
            sudo
        } else {
            Command::new("lynis")
        };
        let Ok(code) = scan(
            cmd.args(["audit", "system", "--quick", "--no-colors", "--report-file"])
                .arg(&file)
                .arg("--log-file")
                .arg(log),
        ) else {
            return report.finding(Fail, "lynis could not run");
        };
        stats.privileged = root || options.prompt;
        if !stats.privileged {
            report.finding(
                Warn,
                "running Lynis without sudo; rerun with --allow-sudo-prompt for deeper OS checks",
            )?;
        }
        if code != Some(0) {
            report.finding(Fail, "lynis exited unsuccessfully")?;
        }
        if let Some(dest) = options.keep {
            if keep(dir.path(), &dest).is_err() {
                report.finding(
                    Fail,
                    "cannot keep Lynis artifacts; use a private directory with unused filenames",
                )?;
            } else if report.format == Format::Text {
                report.finding(Warn, "kept full Lynis artifacts; review before sharing")?;
            }
        }
        data = fs::read_to_string(file)?;
        Ok(())
    })();
    if result.is_err() {
        report.finding(Fail, "cannot prepare or read Lynis files")?;
    } else if let Some(parsed) = parse(&data, stats.privileged) {
        stats = parsed;
        if stats.lynis_warnings > 0 {
            report.finding(
                Warn,
                &format!("lynis reported {} warnings", stats.lynis_warnings),
            )?;
        }
        let index = stats.hardening_index;
        if let Some(min) = options.minimum
            && index < min
        {
            report.finding(
                Fail,
                &format!("lynis hardening index {index} is below {min}"),
            )?;
        } else {
            report.finding(Pass, &format!("lynis hardening index {index}"))?;
        }
        if report.format == Format::Text {
            writeln!(
                report.stdout,
                "lynis tests performed: {}\nlynis suggestions: {}",
                stats.tests_performed, stats.lynis_suggestions
            )?;
        }
    } else if report.failed == 0 || !data.is_empty() {
        report.finding(Fail, "missing or malformed Lynis report")?;
    }
    report.finish(Scope::Host(stats))
}
