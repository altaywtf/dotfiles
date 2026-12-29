use super::{
    Context,
    Finding::{self, Fail, Ok as Pass, Warn},
    Report, Scope,
    command::query,
    variable,
};
use crate::Selection;
use std::{
    collections::BTreeMap,
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};
mod access;
mod codex;
mod files;

type Settings = BTreeMap<String, String>;
fn settings(path: &Path) -> io::Result<Settings> {
    let data = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Settings::new()),
        Err(e) => return Err(e),
    };
    let mut settings = Settings::new();
    for line in data.lines() {
        let Some((key, value)) = line.trim().split_once('=') else {
            continue;
        };
        let value = match value.as_bytes().first() {
            Some(b'\'' | b'"')
                if value.len() >= 2 && value.as_bytes().last() == value.as_bytes().first() =>
            {
                &value[1..value.len() - 1]
            }
            _ if value.contains(['#', '\'', '"']) || value.contains(char::is_whitespace) => {
                continue;
            }
            _ => value,
        };
        settings.insert(key.to_owned(), value.to_owned());
    }
    Ok(settings)
}

fn checks(
    report: &mut Report<'_>,
    ctx: &Context<'_>,
    dev: Option<(Selection, PathBuf)>,
    user: &str,
    devbox_user: &mut String,
) -> io::Result<()> {
    // Every command capture depends on the scratch directory. Report one setup failure
    // instead of diagnosing each CLI as unavailable when TMPDIR is unusable.
    if fs::create_dir_all(std::env::temp_dir()).is_err() {
        return report.finding(Fail, "cannot prepare the audit temporary directory");
    }
    let home = ctx.home;
    let policy = settings(
        &variable("AUDIT_POLICY_FILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config/dotfiles/audit.env")),
    )?;
    let devbox = dev.is_some();
    let mut network = true;
    if let Some((profile, path)) = dev {
        report.section("local devbox config")?;
        network = matches!(
            profile,
            Selection::Devbox | Selection::DevboxPersonal | Selection::WorkstationPersonal
        );
        files::mode(report, &path, Some(0o600), Some(Warn), Fail)?;
        *devbox_user = settings(&path)?
            .remove("DEVBOX_USER")
            .filter(|s| !s.is_empty())
            .or_else(|| variable("DEVBOX_USER"))
            .unwrap_or_else(|| user.into());
        if !valid_user(devbox_user) {
            devbox_user.clear();
            return report.finding(Fail, "invalid devbox user");
        }
        if user != devbox_user {
            report.finding(Warn, "DEVBOX_USER differs from current user")?;
        }
    } else {
        report.section("local config file modes")?;
        for path in [
            ".gitconfig.local",
            ".ssh/config.local",
            ".codex/config.toml",
        ] {
            files::mode(report, &home.join(path), Some(0o600), Some(Warn), Fail)?;
        }
    }
    report.section("local secret scan")?;
    if files::secrets(report, ctx, devbox).is_err() {
        report.finding(
            Fail,
            "local secret scan could not stage or classify files safely",
        )?;
    }
    files::privacy(report, ctx, devbox)?;
    if devbox {
        codex::private(report, home)?;
        report.section("home root pollution")?;
        for name in [
            "node_modules",
            "package.json",
            "package-lock.json",
            "pnpm-lock.yaml",
            "yarn.lock",
        ] {
            if home.join(name).exists() {
                report.finding(
                    Warn,
                    &format!("home root contains project artifact: {name}"),
                )?;
            }
        }
        report.section("project directory privacy")?;
        let projects = home.join("projects");
        for path in [&projects, &projects.join(devbox_user)] {
            files::mode(report, path, None, None, Warn)?;
        }
    } else {
        codex::logs(report, home, &policy)?;
    }
    access::git(report, home, &policy, devbox)?;
    if network {
        access::network(report, ctx, devbox)?;
    }
    Ok(())
}
fn valid_user(user: &str) -> bool {
    !matches!(user, "" | "." | "..")
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub(super) fn run(
    mut report: Report<'_>,
    ctx: &Context<'_>,
    dev: Option<(Selection, PathBuf)>,
) -> io::Result<u8> {
    let user = variable("USER")
        .filter(|s| valid_user(s))
        .unwrap_or_default();
    let mut devbox_user = String::new();
    let devbox = dev.is_some();
    if checks(&mut report, ctx, dev, &user, &mut devbox_user).is_err() {
        report.finding(Fail, "cannot complete local audit checks")?;
    }
    report.finish(if devbox {
        Scope::Devbox {
            user: &user,
            devbox_user: &devbox_user,
        }
    } else {
        Scope::Workstation
    })
}
