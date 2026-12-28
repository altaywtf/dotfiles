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

fn bundle(profile: Selection) -> Command {
    let mut cmd = Command::new("brew");
    cmd.arg("bundle")
        .env("HOMEBREW_BUNDLE_DOTFILES_PROFILE", profile.name());
    cmd
}

fn bundle_no_update(profile: Selection) -> Command {
    let mut cmd = bundle(profile);
    cmd.env("HOMEBREW_NO_AUTO_UPDATE", "1");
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
            let list = run(bundle_no_update(profile)
                .args(["list", flag, "--file"])
                .arg(file))?;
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

pub(super) fn packages(home: &Path, name: &str, check: bool) -> Result<String, (u8, String)> {
    let profile: Selection = serde_json::from_value(name.into())
        .map_err(|_| (2, "Invalid Homebrew profile".to_string()))?;
    if matches!(profile, Selection::Agent | Selection::DevboxManaged) {
        return Err((2, "Homebrew requires a macOS profile".into()));
    }
    let conflict = |e: Error| (3, e.to_string());
    let _lock =
        crate::transaction::Lock::acquire(home, std::time::Duration::ZERO).map_err(conflict)?;
    let state = crate::inspect(home).map_err(conflict)?;
    if state.pending.is_some() || state.recorded == Some(Selection::Agent) {
        return Err((
            3,
            "Homebrew requires a human account without a pending switch".into(),
        ));
    }
    let fail = |e: Error| (1, e.to_string());
    let repo = env::current_dir().map_err(fail)?;
    if check {
        check_packages(home, &repo, profile).map_err(fail)?;
    } else {
        let files = files(&repo, profile).map_err(fail)?;
        let external = skips(home, profile, &files).map_err(fail)?;
        trust_taps(&files).map_err(fail)?;
        for file in files {
            println!("\n## brew bundle --file {}", file.display());
            let status = bundle(profile)
                .envs(&external)
                .arg("--file")
                .arg(file)
                .status()
                .map_err(fail)?;
            if !status.success() {
                return Err((
                    status
                        .code()
                        .and_then(|code| u8::try_from(code).ok())
                        .unwrap_or(1),
                    format!("brew bundle exited with {status}"),
                ));
            }
        }
    }
    Ok(format!("Homebrew packages ready for {name}"))
}

pub(crate) fn maintain_packages(home: &Path, repo: &Path, profile: Selection) -> io::Result<()> {
    let files = files(repo, profile)?;
    let external = skips(home, profile, &files)?;
    let mut missing = false;
    for file in &files {
        let status = capture(
            bundle_no_update(profile)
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
    trust_taps(&files)?;
    for file in files {
        super::require(
            bundle_no_update(profile)
                .envs(&external)
                .args(["--no-upgrade", "--file"])
                .arg(file),
        )?;
    }
    Ok(())
}

fn trust_taps(files: &[PathBuf]) -> io::Result<()> {
    if capture(
        Command::new("brew").args(["trust", "--help"]),
        "Homebrew trust",
    )?
    .code
        == Some(0)
    {
        for file in files {
            for line in fs::read_to_string(file)?.lines() {
                if let Some(rest) = line.trim_start().strip_prefix("tap")
                    && rest.starts_with(char::is_whitespace)
                    && let Some((tap, _)) = rest
                        .trim_start()
                        .strip_prefix('"')
                        .and_then(|s| s.split_once('"'))
                    && !tap.is_empty()
                {
                    super::require(Command::new("brew").args(["trust", "--tap", tap]))
                        .map_err(|e| Error::other(format!("Failed to trust tap {tap}: {e}")))?;
                }
            }
        }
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
            bundle_no_update(profile)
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
        bundle_no_update(profile)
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
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn packages_require_one_explicit_mac_profile() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        fs::create_dir(home.path().join(".dotfiles-profile.lock"))?;
        for args in [
            vec!["apply", "packages"],
            vec!["apply", "packages", "--profile", "agent"],
            vec!["apply", "packages", "--profile", "devbox managed"],
            vec!["check", "packages", "--profile", "base --switch-profile"],
            vec!["apply", "packages", "--profile", "base", "--cleanup"],
            vec![
                "check",
                "packages",
                "--profile",
                "base",
                "--profile",
                "base",
            ],
        ] {
            let args = args.into_iter().map(String::from).collect::<Vec<_>>();
            assert_eq!(super::super::run(home.path(), &args).unwrap_err().0, 2);
        }
        Ok(())
    }

    #[test]
    fn package_commands() -> io::Result<()> {
        if let Ok(action) = env::var("FAKE_PACKAGE_ACTION") {
            let home = env::current_dir()?;
            assert_eq!(env::var_os("PATH").unwrap(), home.as_os_str());
            let result = if action == "maintain" {
                maintain_packages(&home, &home, Selection::Base).map_err(|e| (1, e.to_string()))
            } else {
                super::super::run(
                    &home,
                    &[
                        action,
                        "packages".into(),
                        "--profile".into(),
                        "devbox personal".into(),
                    ],
                )
                .map(drop)
            };
            assert_eq!(
                result.map_err(|(code, message)| {
                    eprintln!("{message}");
                    code
                }),
                env::var("FAIL_CODE")
                    .ok()
                    .map_or(Ok(()), |s| Err(s.parse().unwrap()))
            );
            return Ok(());
        }
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let fake = root.join("brew");
        fs::write(
            &fake,
            r#"#!/bin/sh
printf '%s|%s|%s|%s\n' "$*" "$HOMEBREW_BUNDLE_DOTFILES_PROFILE" "$HOMEBREW_NO_AUTO_UPDATE" "$HOMEBREW_BUNDLE_BREW_SKIP" >> calls
case "$1 $2" in
  'trust --tap') exit "${TRUST_EXIT:-0}" ;;
  'bundle check') exit "${CHECK_EXIT:-0}" ;;
  'bundle list') echo git ;;
  'bundle cleanup') echo "$DRIFT" ;;
  'bundle --file') read -r answer && [ "$answer" = yes ] || exit 19
                   exit "${INSTALL_EXIT:-0}" ;;
esac
"#,
        )?;
        fs::set_permissions(fake, fs::Permissions::from_mode(0o755))?;
        fs::create_dir(root.join("homebrew"))?;
        let files = [
            "homebrew/Brewfile",
            "homebrew/Brewfile.desktop",
            "homebrew/Brewfile.devbox",
            "homebrew/Brewfile.personal",
            "Brewfile.local",
        ];
        for file in files {
            fs::write(root.join(file), "")?;
        }
        fs::write(
            root.join(files[0]),
            "tap \"example/tools\", trusted: true\nbrew \"git\"\n",
        )?;
        fs::write(root.join("input"), "yes\n".repeat(files.len()))?;
        let run = |action: &str, vars: &[(&str, &str)]| -> io::Result<String> {
            fs::write(root.join("calls"), "")?;
            let output = Command::new(env::current_exe()?)
                .args([
                    "--exact",
                    "darwin::brew::tests::package_commands",
                    "--nocapture",
                ])
                .current_dir(&root)
                .env_clear()
                .env("HOME", &root)
                .env("PATH", &root)
                .env("FAKE_PACKAGE_ACTION", action)
                .envs(vars.iter().copied())
                .stdin(fs::File::open(root.join("input"))?)
                .output()?;
            assert!(output.status.success(), "{output:?}");
            Ok(fs::read_to_string(root.join("calls"))?.replace(root.to_str().unwrap(), "ROOT"))
        };
        let calls = run("apply", &[])?;
        let mut expected = "trust --help|||\ntrust --tap example/tools|||\n".to_owned();
        for file in files {
            expected.push_str(&format!("bundle --file ROOT/{file}|devbox personal||\n"));
        }
        assert_eq!(calls, expected);
        assert!(!root.join(".config/dotfiles/profile").exists());
        let failed = run("apply", &[("INSTALL_EXIT", "19"), ("FAIL_CODE", "19")])?;
        assert_eq!(failed.matches("bundle --file").count(), 1);
        let check = run("check", &[])?;
        assert_eq!(
            check.matches("bundle check --no-upgrade").count(),
            files.len()
        );
        assert_eq!(
            check.matches("|devbox personal|1|").count(),
            files.len() + 1
        );
        assert!(check.contains("bundle cleanup --file ROOT/Brewfile.composed."));
        assert!(!check.contains("--force"));
        run(
            "check",
            &[("DRIFT", "Would uninstall git"), ("FAIL_CODE", "1")],
        )?;
        let maintained = run("maintain", &[])?;
        assert_eq!(maintained.matches("bundle check --no-upgrade").count(), 2);
        assert!(!maintained.contains("trust"));
        let missing = run("maintain", &[("CHECK_EXIT", "1")])?;
        assert_eq!(missing.matches("bundle --no-upgrade --file").count(), 2);
        assert!(!run("apply", &[("TRUST_EXIT", "1"), ("FAIL_CODE", "1")])?.contains("bundle"));
        assert!(
            run(
                "apply",
                &[("HOMEBREW_BUNDLE_BREW_SKIP", "git"), ("FAIL_CODE", "1")]
            )?
            .is_empty()
        );
        let config = root.join(".config/dotfiles");
        fs::create_dir_all(&config)?;
        let validator = root.join("validator");
        fs::write(&validator, "#!/bin/sh\n[ \"$1\" = --version ]\n")?;
        fs::set_permissions(&validator, fs::Permissions::from_mode(0o755))?;
        fs::write(
            config.join("external-homebrew.plist"),
            format!(
                r#"<?xml version="1.0"?>
<plist version="1.0"><dict>
<key>version</key><integer>1</integer>
<key>capabilities</key><array><dict>
<key>validator</key><string>command</string>
<key>packageType</key><string>brew</string>
<key>name</key><string>git</string>
<key>path</key><string>{}</string>
<key>arguments</key><array><string>--version</string></array>
</dict></array></dict></plist>"#,
                validator.display()
            ),
        )?;
        let external = run("apply", &[("HOMEBREW_NO_AUTO_UPDATE", "1")])?;
        assert_eq!(
            external.matches("|devbox personal|1|git").count(),
            files.len()
        );
        assert!(
            external
                .contains("bundle list --formula --file ROOT/homebrew/Brewfile|devbox personal|1|")
        );
        fs::remove_file(validator)?;
        assert!(!run("apply", &[("FAIL_CODE", "1")])?.contains("trust"));
        fs::remove_file(config.join("external-homebrew.plist"))?;
        fs::write(config.join("profile"), "base\n")?;
        assert!(run("apply", &[])?.contains("bundle --file ROOT/homebrew/Brewfile.devbox"));
        assert_eq!(fs::read_to_string(config.join("profile"))?, "base\n");
        assert!(!config.join("profile.pending").exists());
        fs::write(
            config.join("profile.pending"),
            r#"{"from":"base","to":"devbox personal"}"#,
        )?;
        assert!(run("check", &[("FAIL_CODE", "3")])?.is_empty());
        assert!(run("apply", &[("FAIL_CODE", "3")])?.is_empty());
        fs::remove_file(config.join("profile.pending"))?;
        fs::write(config.join("profile"), "agent\n")?;
        assert!(run("apply", &[("FAIL_CODE", "3")])?.is_empty());
        Ok(())
    }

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
