use super::*;
use crate::audit::{command::scan, scratch};
use std::collections::BTreeSet;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, symlink};

fn skip(report: &mut Report<'_>, path: &Path) -> io::Result<()> {
    report.finding(Warn, &format!("audit coverage skipped: {}", path.display()))
}

// Follow explicit roots and linked files, but never recurse through a discovered directory link.
pub(super) fn files(
    report: &mut Report<'_>,
    root: &Path,
    depth: usize,
    projects: bool,
) -> io::Result<Vec<PathBuf>> {
    let mut result = Vec::new();
    let mut pending = vec![(root.to_owned(), depth)];
    while let Some((path, depth)) = pending.pop() {
        if path.is_file() {
            result.push(path);
            continue;
        }
        let entries = match fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound && path == root && !path.is_symlink() => {
                continue;
            }
            Err(_) => {
                skip(report, &path)?;
                continue;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                skip(report, &path)?;
                continue;
            };
            let child = entry.path();
            let Ok(kind) = entry.file_type() else {
                skip(report, &child)?;
                continue;
            };
            if kind.is_dir() {
                if depth > 0
                    && !(projects
                        && matches!(
                            entry.file_name().to_str(),
                            Some("node_modules" | ".git" | "target" | ".build")
                        ))
                {
                    pending.push((child, depth - 1));
                }
            } else if kind.is_file() || (kind.is_symlink() && child.is_file()) {
                result.push(child);
            } else if kind.is_symlink() && !(projects && child.is_dir()) {
                skip(report, &child)?;
            }
        }
    }
    result.sort();
    Ok(result)
}

fn dotfiles(report: &mut Report<'_>, home: &Path) -> io::Result<Vec<PathBuf>> {
    let mut selected = Vec::new();
    for entry in fs::read_dir(home)? {
        let entry = entry?;
        let name = entry.file_name();
        if !name.as_encoded_bytes().starts_with(b".")
            || matches!(
                name.to_str(),
                Some(".CFUserTextEncoding" | ".DS_Store" | ".localized" | ".npmrc")
            )
        {
            continue;
        }
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_file() || (kind.is_symlink() && path.is_file()) {
            selected.push(path);
        } else if kind.is_symlink() {
            skip(report, &path)?;
        }
    }
    selected.sort();
    Ok(selected)
}

fn sources(
    report: &mut Report<'_>,
    ctx: &Context<'_>,
    devbox: bool,
) -> io::Result<BTreeSet<PathBuf>> {
    let home = ctx.home;
    let mut selected = BTreeSet::new();
    selected.extend(dotfiles(report, home)?);
    for path in files(report, &home.join(".ssh"), 0, false)? {
        if path
            .file_name()
            .unwrap_or_default()
            .as_encoded_bytes()
            .starts_with(b"config")
        {
            selected.insert(path);
        }
    }
    selected.extend(files(
        report,
        &home.join("Library/LaunchAgents"),
        usize::MAX,
        false,
    )?);
    if devbox {
        selected.extend(files(
            report,
            &ctx.system.join("Library/LaunchDaemons"),
            usize::MAX,
            false,
        )?);
    } else {
        for path in &selected {
            match fs::read(path) {
                Ok(data) if data.windows(5).any(|s| s == b"op://") => report.finding(
                    Warn,
                    &format!("{} contains 1Password item references", path.display()),
                )?,
                Err(_) => skip(report, path)?,
                _ => {}
            }
        }
    }
    for dir in [".aws", ".docker", ".bash_sessions", ".zsh_sessions"] {
        selected.extend(files(report, &home.join(dir), usize::MAX, false)?);
    }
    Ok(selected)
}

pub(super) fn secrets(report: &mut Report<'_>, ctx: &Context<'_>, devbox: bool) -> io::Result<()> {
    let paths = sources(report, ctx, devbox)?;
    for tool in ["gitleaks", "trufflehog"] {
        if !matches!(query(Command::new(tool).arg("--version")),Ok(o) if o.code==Some(0)) {
            return report.finding(
                Fail,
                &format!("{tool} is unavailable for local secret scan"),
            );
        }
    }
    if paths.is_empty() {
        return report.finding(
            Warn,
            "no readable local config files found for gitleaks secret scan",
        );
    }
    let stage = scratch()?;
    let root = stage.path().join("scan");
    fs::DirBuilder::new().mode(0o700).create(&root)?;
    for path in &paths {
        let destination = match path.strip_prefix(ctx.home) {
            Ok(relative) => root.join("home").join(relative),
            Err(_) => root
                .join("root")
                .join(path.strip_prefix("/").map_err(io::Error::other)?),
        };
        fs::create_dir_all(destination.parent().unwrap())?;
        let target = path.canonicalize()?;
        if !target.is_file() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        symlink(target, destination)?;
    }
    let file = stage.path().join("gitleaks-report.json");
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&file)?;
    let leaks = scan(
        Command::new("gitleaks")
            .args([
                "dir",
                "--follow-symlinks",
                "--redact",
                "--exit-code",
                "183",
                "--no-banner",
                "--log-level",
                "error",
                "--report-format",
                "json",
                "--report-path",
            ])
            .arg(&file)
            .arg(&root),
    );
    let verified = scan(
        Command::new("trufflehog")
            .args([
                "filesystem",
                "--no-update",
                "--no-color",
                "--results=verified",
                "--fail",
                "--force-skip-binaries",
                "--force-skip-archives",
                "--max-symlink-depth=1",
            ])
            .arg(&root),
    );
    let policy = fs::read(ctx.repo.join("audit/secrets/gitleaks-policy.json"))?;
    report.local_scan(
        &root,
        paths.len(),
        &policy,
        leaks.ok().flatten(),
        &fs::read(file)?,
        verified.ok().flatten(),
    )
}

pub(super) fn mode(
    report: &mut Report<'_>,
    path: &Path,
    expected: Option<u32>,
    missing: Option<Finding>,
    mismatch: Finding,
) -> io::Result<()> {
    let name = path.display();
    match path.metadata() {
        Ok(info) => {
            let mode = info.mode() & 0o777;
            let valid = expected.map_or(mode & 0o077 == 0, |value| value == mode);
            if valid {
                report.finding(Pass, &format!("{name} mode {mode:o}"))
            } else if let Some(expected) = expected {
                report.finding(
                    mismatch,
                    &format!("{name} mode is {mode:o}, expected {expected:o}"),
                )
            } else {
                report.finding(
                    mismatch,
                    &format!("{name} mode {mode:o} is group/world accessible"),
                )
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound && !path.is_symlink() => match missing {
            Some(level) => report.finding(level, &format!("missing {name}")),
            None => Ok(()),
        },
        Err(_) => report.finding(mismatch, &format!("cannot inspect mode for {name}")),
    }
}

fn private_key(line: &str) -> bool {
    if line.starts_with("---- BEGIN SSH2 PRIVATE KEY ----")
        || line.starts_with("---- BEGIN SSH2 ENCRYPTED PRIVATE KEY ----")
        || line.starts_with("PuTTY-User-Key-File-2:")
        || line.starts_with("PuTTY-User-Key-File-3:")
    {
        return true;
    }
    line.strip_prefix("-----BEGIN ")
        .and_then(|s| s.split_once("PRIVATE KEY-----"))
        .is_some_and(|(prefix, _)| {
            prefix.is_empty()
                || prefix.strip_suffix(' ').is_some_and(|s| {
                    s.bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                })
        })
}

pub(super) fn privacy(report: &mut Report<'_>, ctx: &Context<'_>, devbox: bool) -> io::Result<()> {
    let home = ctx.home;
    let npm = home.join(".npmrc");
    if npm.exists() || npm.is_symlink() {
        mode(report, &npm, Some(0o600), Some(Fail), Fail)?;
        match fs::read_to_string(&npm) {
            Ok(data)
                if data.lines().any(|line| {
                    line.split_once('=').is_some_and(|(key, _)| {
                        matches!(
                            key.trim(),
                            "_auth"
                                | "_authToken"
                                | "username"
                                | "_password"
                                | "certfile"
                                | "keyfile"
                        )
                    })
                }) =>
            {
                report.finding(
                    Fail,
                    ".npmrc contains auth settings without a registry scope",
                )?
            }
            Err(_) => report.finding(Fail, "cannot read npm auth settings")?,
            _ => {}
        }
    }
    let docker = home.join(".docker/config.json");
    if docker.exists() {
        if devbox {
            report.count_scanned(1);
        }
        match fs::read_to_string(docker) {
            Ok(data)
                if data
                    .split("\"auth\"")
                    .skip(1)
                    .any(|s| s.trim_start().starts_with(':')) =>
            {
                report.finding(Fail, "inline Docker auth material")?
            }
            Err(_) => report.finding(Warn, "cannot inspect Docker configuration")?,
            _ => {}
        }
    }
    report.section("SSH key file permissions")?;
    let ssh = home.join(".ssh");
    if !ssh.exists() {
        report.finding(Warn, "missing SSH directory")?;
    }
    for path in files(report, &ssh, usize::MAX, false)? {
        match fs::read(&path) {
            Ok(data) if String::from_utf8_lossy(&data).lines().any(private_key) => {
                mode(report, &path, None, Some(Warn), Fail)?
            }
            Err(_) => skip(report, &path)?,
            _ => {}
        }
    }
    report.section("project env file privacy")?;
    for path in files(report, &home.join("projects"), 5, true)? {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if (name == ".env" || (name.starts_with(".env.") && name.len() > 5))
            && ![".example", ".sample", ".template"]
                .iter()
                .any(|ext| name.ends_with(ext))
        {
            mode(report, &path, None, Some(Warn), Warn)?;
        }
    }
    report.section("TLS trust store")?;
    for (file, pem) in [
        ("etc/ssl/cert.pem", true),
        ("etc/ca-certificates.conf", false),
    ] {
        let path = ctx.system.join(file);
        let text = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                skip(report, &path)?;
                continue;
            }
        };
        if text.lines().any(|line| {
            if pem {
                line.starts_with("=== ")
                    && (line.ends_with("/CN=AAA Certificate Services")
                        || line.ends_with("/CN=emSign ECC Root CA - G3"))
            } else {
                matches!(
                    line,
                    "mozilla/Comodo_AAA_Services_root.crt" | "mozilla/emSign_ECC_Root_CA_-_G3.crt"
                )
            }
        }) {
            report.finding(
                Fail,
                &format!(
                    "{} contains roots of the compromised eMudhra intermediates",
                    path.display()
                ),
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::Format;
    #[test]
    fn discover_linked_and_broken() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        fs::write(home.join("config"), "fixture").unwrap();
        symlink(home.join("config"), home.join(".zshrc")).unwrap();
        for name in [".broken", ".npmrc", "unrelated"] {
            symlink(home.join("absent"), home.join(name)).unwrap();
        }
        for direct in [false, true] {
            let mut out = Vec::new();
            let mut err = Vec::new();
            let mut report = Report::new(Format::Text, &mut out, &mut err);
            if direct {
                assert!(
                    files(&mut report, &home.join(".broken"), 0, false)
                        .unwrap()
                        .is_empty()
                );
            } else {
                assert_eq!(dotfiles(&mut report, home).unwrap(), [home.join(".zshrc")]);
            }
            assert_eq!(
                String::from_utf8(err).unwrap(),
                format!("warn audit coverage skipped: {}/.broken\n", home.display())
            );
        }
    }
    #[test]
    fn mismatch_policy() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(".zshrc");
        fs::write(&path, "fixture").unwrap();
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut report = Report::new(Format::Json, &mut out, &mut err);
        mode(&mut report, &path, Some(0o600), Some(Fail), Warn).unwrap();
        assert_eq!(report.warnings, 1);
        assert_eq!(report.failed, 0);
    }
}
