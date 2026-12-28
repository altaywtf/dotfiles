use crate::{Selection, checked, clients::capture};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{self, Error, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct External {
    version: u8,
    capabilities: Vec<Capability>,
}

#[derive(Deserialize)]
#[serde(
    tag = "validator",
    rename_all = "lowercase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Capability {
    Command {
        package_type: String,
        name: String,
        path: PathBuf,
        arguments: Vec<String>,
    },
    Bundle {
        package_type: String,
        name: String,
        path: PathBuf,
        bundle_identifier: String,
        team_identifier: String,
    },
}

fn invalid() -> Error {
    Error::other("Invalid external Homebrew capability")
}

fn run(cmd: &mut Command) -> io::Result<String> {
    let reply = capture(cmd, "Homebrew")?;
    if reply.code != Some(0) {
        return Err(Error::other(format!(
            "{:?} validation failed",
            cmd.get_program()
        )));
    }
    Ok(reply.stdout)
}

impl Capability {
    fn package(&self) -> io::Result<(&str, &str)> {
        let (kind, name) = match self {
            Self::Command {
                package_type, name, ..
            }
            | Self::Bundle {
                package_type, name, ..
            } => (package_type.as_str(), name.as_str()),
        };
        if !matches!(kind, "brew" | "cask")
            || name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"@+._/-".contains(&b))
        {
            return Err(invalid());
        }
        Ok((kind, name))
    }

    fn validate(&self) -> io::Result<()> {
        match self {
            Self::Command {
                path, arguments, ..
            } => {
                if !path.is_absolute() || arguments.len() > 3 {
                    return Err(invalid());
                }
                let info = path.metadata()?;
                if !info.is_file()
                    || info.mode() & 0o111 == 0
                    || info.mode() & 0o022 != 0
                    || ![0, rustix::process::getuid().as_raw()].contains(&info.uid())
                {
                    return Err(invalid());
                }
                run(Command::new(path).args(arguments))?;
            }
            Self::Bundle {
                package_type,
                path,
                bundle_identifier,
                team_identifier,
                ..
            } => {
                if package_type != "cask"
                    || !path.is_absolute()
                    || !path.extension().is_some_and(|s| s == "app")
                    || !path.symlink_metadata()?.is_dir()
                    || bundle_identifier.is_empty()
                    || team_identifier.is_empty()
                    || team_identifier == "not set"
                {
                    return Err(invalid());
                }
                let id = run(Command::new("/usr/libexec/PlistBuddy")
                    .args(["-c", "Print :CFBundleIdentifier"])
                    .arg(path.join("Contents/Info.plist")))?;
                if id.trim() != bundle_identifier {
                    return Err(invalid());
                }
                run(Command::new("/usr/bin/codesign")
                    .args(["--verify", "--deep", "--strict"])
                    .arg(path))?;
                let detail = capture(
                    Command::new("/usr/bin/codesign")
                        .args(["-dv", "--verbose=4"])
                        .arg(path),
                    "codesign",
                )?;
                if detail.code != Some(0)
                    || detail
                        .stdout
                        .lines()
                        .chain(detail.stderr.lines())
                        .find_map(|l| l.strip_prefix("TeamIdentifier="))
                        != Some(team_identifier.as_str())
                {
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }
}

fn files(repo: &Path, profile: Selection) -> io::Result<Vec<PathBuf>> {
    let facts = profile.facts();
    let mut files = vec![repo.join("homebrew/Brewfile")];
    if facts.workstation || facts.devbox {
        files.push(repo.join("homebrew/Brewfile.desktop"));
        files.push(repo.join(if facts.workstation {
            "homebrew/Brewfile.workstation"
        } else {
            "homebrew/Brewfile.devbox"
        }));
        if facts.personal {
            files.push(repo.join("homebrew/Brewfile.personal"));
            if facts.workstation {
                files.push(repo.join("homebrew/Brewfile.personal-workstation"));
            }
        }
    }
    let local = env::var_os("DOTFILES_BREWFILE_LOCAL")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.join("Brewfile.local"));
    if checked(&local, false)? {
        files.push(local);
    }
    Ok(files)
}

fn brew(profile: Selection) -> Command {
    let mut cmd = Command::new("brew");
    cmd.arg("bundle")
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        .env("HOMEBREW_BUNDLE_DOTFILES_PROFILE", profile.name());
    cmd
}

fn skips(
    home: &Path,
    profile: Selection,
    files: &[PathBuf],
) -> io::Result<BTreeMap<String, String>> {
    for kind in ["BREW", "CASK", "TAP", "MAS"] {
        if env::var_os(format!("HOMEBREW_BUNDLE_{kind}_SKIP")).is_some_and(|s| !s.is_empty()) {
            return Err(Error::other(
                "Ambient Homebrew Bundle skip variables are unsupported",
            ));
        }
    }
    let path = env::var_os("DOTFILES_EXTERNAL_HOMEBREW_FILE")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config/dotfiles/external-homebrew.plist"));
    let mut result = BTreeMap::new();
    if !checked(&path, false)? {
        return Ok(result);
    }
    if !fs::read(&path)?.starts_with(b"<?xml ") {
        return Err(invalid());
    }
    let data = run(Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-"])
        .arg(&path))?;
    let external: External = serde_json::from_str(&data).map_err(|_| invalid())?;
    if external.version != 1 {
        return Err(invalid());
    }
    let mut seen = BTreeSet::new();
    for item in &external.capabilities {
        let (kind, name) = item.package()?;
        if !seen.insert((kind, name)) {
            return Err(invalid());
        }
        let flag = if kind == "brew" {
            "--formula"
        } else {
            "--cask"
        };
        let mut found = false;
        for file in files {
            let list = run(brew(profile).args(["list", flag, "--file"]).arg(file))?;
            if list.lines().any(|s| s == name)
                || (name.contains('/')
                    && list.lines().any(|s| Some(s) == name.rsplit('/').next())
                    && fs::read_to_string(file)?
                        .lines()
                        .any(|s| s.trim() == format!("{kind} \"{name}\"")))
            {
                found = true;
                break;
            }
        }
        if !found {
            return Err(Error::other(format!("Undeclared external package: {name}")));
        }
        item.validate()?;
        let key = format!("HOMEBREW_BUNDLE_{}_SKIP", kind.to_ascii_uppercase());
        let value = result.entry(key).or_insert_with(String::new);
        if !value.is_empty() {
            value.push(' ');
        }
        value.push_str(name);
    }
    Ok(result)
}

pub(crate) fn maintain_packages(home: &Path, repo: &Path, profile: Selection) -> io::Result<()> {
    let files = files(repo, profile)?;
    let external = skips(home, profile, &files)?;
    let mut missing = false;
    for file in &files {
        let status = capture(
            brew(profile)
                .envs(&external)
                .args(["check", "--no-upgrade", "--file"])
                .arg(file),
            "Homebrew bundle check",
        )?;
        missing |= status.code != Some(0);
    }
    if !missing {
        return Ok(());
    }
    if capture(
        Command::new("brew").args(["trust", "--help"]),
        "Homebrew trust",
    )?
    .code
        == Some(0)
    {
        for file in &files {
            for line in fs::read_to_string(file)?.lines() {
                if let Some(rest) = line.trim_start().strip_prefix("tap")
                    && rest.starts_with(char::is_whitespace)
                    && let Some((tap, _)) = rest
                        .trim_start()
                        .strip_prefix('"')
                        .and_then(|s| s.split_once('"'))
                    && !tap.is_empty()
                {
                    super::require(Command::new("brew").args(["trust", "--tap", tap]))?;
                }
            }
        }
    }
    for file in files {
        super::require(
            brew(profile)
                .envs(&external)
                .args(["--no-upgrade", "--file"])
                .arg(file),
        )?;
    }
    Ok(())
}

pub(crate) fn check_packages(home: &Path, repo: &Path, profile: Selection) -> io::Result<()> {
    let files = files(repo, profile)?;
    let external = skips(home, profile, &files)?;
    let mut composed = tempfile::Builder::new()
        .prefix("Brewfile.composed.")
        .tempfile_in(repo)?;
    for file in &files {
        let contents = fs::read_to_string(file)?;
        let check = capture(
            brew(profile)
                .envs(&external)
                .args(["check", "--no-upgrade", "--file"])
                .arg(file)
                .arg("--verbose"),
            "Homebrew bundle check",
        )
        .map_err(|e| Error::other(format!("{}: {e}", file.display())))?;
        if check.code != Some(0) {
            let detail = [check.stderr.trim(), check.stdout.trim()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            return Err(Error::other(format!(
                "Homebrew bundle check failed for {}:\n{detail}",
                file.display()
            )));
        }
        writeln!(composed, "{contents}")?;
    }
    let reply = capture(
        brew(profile)
            .args(["cleanup", "--file"])
            .arg(composed.path()),
        "Homebrew drift",
    )?;
    if reply
        .stdout
        .lines()
        .any(|s| s.starts_with("Would uninstall") || s.starts_with("Would untap"))
    {
        return Err(Error::other(format!(
            "Installed Homebrew packages differ:\n{}",
            reply.stdout.trim()
        )));
    }
    if reply.code != Some(0) && !reply.stdout.lines().any(|s| s.starts_with("Would ")) {
        return Err(Error::other("Homebrew could not report package drift"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_unknown_fields_and_unsafe_commands() -> io::Result<()> {
        let mut data = serde_json::json!({"validator":"command","packageType":"brew","name":"git","path":"/usr/bin/true","arguments":[]});
        let parse = |v: &serde_json::Value| serde_json::from_value::<Capability>(v.clone());
        parse(&data)?.validate()?;
        data["path"] = "relative".into();
        assert!(parse(&data)?.validate().is_err());
        data["extra"] = true.into();
        assert!(parse(&data).is_err());
        Ok(())
    }
}
