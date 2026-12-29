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

    fn validate(
        &self,
        mut execute: impl FnMut(&mut Command) -> io::Result<crate::clients::Reply>,
    ) -> io::Result<()> {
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
                if execute(Command::new(path).args(arguments))?.code != Some(0) {
                    return Err(Error::other(format!(
                        "External command validation failed: {}",
                        path.display()
                    )));
                }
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
                let id = execute(
                    Command::new("/usr/libexec/PlistBuddy")
                        .args(["-c", "Print :CFBundleIdentifier"])
                        .arg(path.join("Contents/Info.plist")),
                )?;
                if id.code != Some(0) || id.stdout.trim() != bundle_identifier {
                    return Err(invalid());
                }
                if execute(
                    Command::new("/usr/bin/codesign")
                        .args(["--verify", "--deep", "--strict"])
                        .arg(path),
                )?
                .code
                    != Some(0)
                {
                    return Err(Error::other(
                        "External bundle signature verification failed",
                    ));
                }
                let detail = execute(
                    Command::new("/usr/bin/codesign")
                        .args(["-dv", "--verbose=4"])
                        .arg(path),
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

fn layers(repo: &Path, profile: Selection) -> Vec<PathBuf> {
    if profile == Selection::Agent {
        return vec![];
    }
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
    files
}

fn files(repo: &Path, profile: Selection) -> io::Result<Vec<PathBuf>> {
    let mut files = layers(repo, profile);
    let local = env::var_os("DOTFILES_BREWFILE_LOCAL")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.join("Brewfile.local"));
    let exists = checked(&local, false).map_err(|e| {
        Error::other(format!("Invalid local Brewfile: {e}; use a regular file owned by this user that is not group or world writable"))
    })?;
    if exists {
        fs::File::open(&local).map_err(|e| {
            Error::other(format!(
                "Cannot read local Brewfile {}: {e}",
                local.display()
            ))
        })?;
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
    if !checked(&path, false)? {
        return Ok(BTreeMap::new());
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
    validated_skips(external, profile, files, external_command)
}

fn external_command(cmd: &mut Command) -> io::Result<crate::clients::Reply> {
    capture(cmd, "external Homebrew capability")
}

fn validated_skips(
    external: External,
    profile: Selection,
    files: &[PathBuf],
    mut execute: impl FnMut(&mut Command) -> io::Result<crate::clients::Reply>,
) -> io::Result<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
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
            let reply = execute(
                bundle_no_update(profile)
                    .args(["list", flag, "--file"])
                    .arg(file),
            )?;
            if reply.code != Some(0) {
                return Err(Error::other(format!(
                    "Cannot list packages in {}",
                    file.display()
                )));
            }
            let list = reply.stdout;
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
        item.validate(&mut execute)?;
        let key = format!("HOMEBREW_BUNDLE_{}_SKIP", kind.to_ascii_uppercase());
        let value = result.entry(key).or_insert_with(String::new);
        if !value.is_empty() {
            value.push(' ');
        }
        value.push_str(name);
    }
    Ok(result)
}

fn composed(repo: &Path, files: &[PathBuf]) -> io::Result<tempfile::NamedTempFile> {
    let mut file = tempfile::Builder::new()
        .prefix("Brewfile.composed.")
        .tempfile_in(repo)?;
    for layer in files {
        let contents = fs::read_to_string(layer)?;
        file.write_all(contents.as_bytes())?;
        if !contents.ends_with('\n') {
            writeln!(file)?;
        }
    }
    Ok(file)
}

pub(super) fn owned_prefix() -> io::Result<PathBuf> {
    let prefix = PathBuf::from(run(Command::new("brew").arg("--prefix"))?.trim());
    if !prefix.is_absolute() || !prefix.is_dir() {
        return Err(Error::other("Invalid Homebrew prefix"));
    }
    let owner = prefix.metadata()?.uid();
    if owner != rustix::process::getuid().as_raw() {
        return Err(Error::other(format!(
            "Homebrew mutations must run as prefix owner (uid {owner})"
        )));
    }
    Ok(prefix)
}

pub(super) fn packages(home: &Path, name: &str, action: &str) -> Result<String, (u8, String)> {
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
    if action == "cleanup" && state.recorded != Some(profile) {
        return Err((3, "Homebrew cleanup requires the recorded profile".into()));
    }
    if action == "check" {
        check_packages(home, &repo, profile).map_err(fail)?;
    } else {
        owned_prefix().map_err(fail)?;
        let files = files(&repo, profile).map_err(fail)?;
        let external = skips(home, profile, &files).map_err(fail)?;
        trust_taps(&files).map_err(fail)?;
        for file in &files {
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
        if action == "cleanup" {
            let contract = composed(&repo, &files).map_err(fail)?;
            let status = bundle(profile)
                .envs(&external)
                .args(["cleanup", "--force", "--file"])
                .arg(contract.path())
                .status()
                .map_err(fail)?;
            if !status.success() {
                return Err((
                    status.code().and_then(|c| c.try_into().ok()).unwrap_or(1),
                    format!("brew bundle cleanup exited with {status}"),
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
    owned_prefix()?;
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
    let composed = composed(repo, &files)?;
    for file in &files {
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
        return Err(Error::other(format!(
            "Homebrew could not report package drift: {} {}",
            reply.stderr.trim(),
            reply.stdout.trim()
        )));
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
            vec!["maintain", "packages"],
            vec![
                "cleanup",
                "packages",
                "--maintenance",
                "--profile",
                "devbox",
            ],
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
    fn package_fixture_entry() -> io::Result<()> {
        if let Ok(action) = env::var("FAKE_PACKAGE_ACTION") {
            let home = env::current_dir()?;
            assert_eq!(env::var_os("PATH").unwrap(), home.as_os_str());
            let result = if action == "maintain" {
                let selection = serde_json::from_value(
                    env::var("PROFILE").unwrap_or_else(|_| "base".into()).into(),
                )?;
                maintain_packages(&home, &home, selection).map_err(|e| (1, e.to_string()))
            } else {
                super::super::run(
                    &home,
                    &[
                        action,
                        "packages".into(),
                        "--profile".into(),
                        env::var("PROFILE").unwrap_or_else(|_| "devbox personal".into()),
                    ],
                )
                .map(drop)
            };
            assert_eq!(
                result.map_err(|(code, message)| {
                    if let Ok(expected) = env::var("FAIL_MESSAGE") {
                        assert!(message.contains(&expected), "{message}");
                    }
                    eprintln!("{message}");
                    code
                }),
                env::var("FAIL_CODE")
                    .ok()
                    .map_or(Ok(()), |s| Err(s.parse().unwrap()))
            );
            return Ok(());
        }
        Ok(())
    }

    fn fixture() -> io::Result<tempfile::TempDir> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let fake = root.join("brew");
        fs::write(
            &fake,
            r#"#!/bin/sh
if [ "$1" = --prefix ]; then echo "${PREFIX:-$HOME}"; exit 0; fi
if [ -n "$HOMEBREW_BUNDLE_BREW_SKIP$HOMEBREW_BUNDLE_CASK_SKIP" ]; then
  printf '%s|%s\n' "$HOMEBREW_BUNDLE_BREW_SKIP" "$HOMEBREW_BUNDLE_CASK_SKIP" >> skips
fi
printf '%s|%s|%s|%s\n' "$*" "$HOMEBREW_BUNDLE_DOTFILES_PROFILE" "$HOMEBREW_NO_AUTO_UPDATE" "$HOMEBREW_BUNDLE_BREW_SKIP$HOMEBREW_BUNDLE_CASK_SKIP" >> calls
case "$1 $2" in
  'trust --tap') exit "${TRUST_EXIT:-0}" ;;
  'bundle check') exit "${CHECK_EXIT:-0}" ;;
  'bundle list')
    case "$3 $5" in
      "--formula "*/Brewfile) echo git ;;
      "--formula "*/Brewfile.local) /usr/bin/grep -q '^brew "not-declared"' "$5" && echo not-declared; exit 0 ;;
      "--cask "*/Brewfile.personal-workstation) echo tailscale-app ;;
      "--cask "*/Brewfile.workstation) echo google-chrome ;;
      "--cask "*/Brewfile.local) echo managed-tool ;;
    esac ;;
  'bundle --no-upgrade') exit "${INSTALL_EXIT:-0}" ;;
  'bundle cleanup') echo "$DRIFT"; if [ "$3" = --force ]; then /bin/cat "$5" > contract; fi; exit "${CLEANUP_EXIT:-0}" ;;
  'bundle --file') read -r answer && [ "$answer" = yes ] || exit 19
                   exit "${INSTALL_EXIT:-0}" ;;
esac
"#,
        )?;
        fs::set_permissions(fake, fs::Permissions::from_mode(0o755))?;
        fs::write(root.join("input"), "yes\n".repeat(6))?;
        Ok(temp)
    }

    fn fixture_run(root: &Path, action: &str, vars: &[(&str, &str)]) -> io::Result<String> {
        fs::write(root.join("calls"), "")?;
        let output = Command::new(env::current_exe()?)
            .args([
                "--exact",
                "darwin::brew::tests::package_fixture_entry",
                "--nocapture",
            ])
            .current_dir(root)
            .env_clear()
            .env("HOME", root)
            .env("PATH", root)
            .env("FAKE_PACKAGE_ACTION", action)
            .envs(vars.iter().copied())
            .stdin(fs::File::open(root.join("input"))?)
            .output()?;
        assert!(output.status.success(), "{output:?}");
        Ok(fs::read_to_string(root.join("calls"))?.replace(root.to_str().unwrap(), "ROOT"))
    }

    mod contract;

    #[test]
    fn package_commands() -> io::Result<()> {
        let temp = fixture()?;
        let root = temp.path().canonicalize()?;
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
        fs::write(
            root.join("homebrew/Brewfile.workstation"),
            "cask \"google-chrome\"",
        )?;
        fs::write(
            root.join("homebrew/Brewfile.personal-workstation"),
            "cask \"tailscale-app\"",
        )?;
        let run = |action: &str, vars: &[(&str, &str)]| fixture_run(&root, action, vars);
        assert!(run("apply", &[("PREFIX", "/"), ("FAIL_CODE", "1")])?.is_empty());
        assert!(run("cleanup", &[("FAIL_CODE", "3")])?.is_empty());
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
        assert_eq!(
            run(
                "maintain",
                &[
                    ("CHECK_EXIT", "1"),
                    ("INSTALL_EXIT", "19"),
                    ("FAIL_CODE", "1")
                ]
            )?
            .matches("bundle --no-upgrade --file")
            .count(),
            1
        );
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
        let plist = config.join("external-homebrew.plist");
        let xml = fs::read_to_string(&plist)?;
        for name in ["tailscale-app", "google-chrome", "example/tap/managed-tool"] {
            fs::write(
                &plist,
                xml.replace(">brew<", ">cask<")
                    .replace(">git<", &format!(">{name}<")),
            )?;
            assert!(!run("apply", &[("FAIL_CODE", "1")])?.contains("trust"));
            if name.contains('/') {
                fs::write(root.join("Brewfile.local"), format!("cask \"{name}\""))?;
                assert!(run("apply", &[])?.contains("|devbox personal||example/tap/managed-tool"));
            }
            let valid = run("apply", &[("PROFILE", "workstation personal")])?;
            assert!(valid.contains(&format!("|workstation personal||{name}")));
        }
        fs::write(&plist, "<plist><dict>")?;
        assert!(run("apply", &[("FAIL_CODE", "1")])?.is_empty());
        fs::write(&plist, xml)?;
        for file in [&plist, &root.join("Brewfile.local")] {
            fs::set_permissions(file, fs::Permissions::from_mode(0o666))?;
            assert!(run("apply", &[("FAIL_CODE", "1")])?.is_empty());
            fs::set_permissions(file, fs::Permissions::from_mode(0o644))?;
            let link = root.join("unsafe");
            std::os::unix::fs::symlink(file, &link)?;
            let key = if file == &plist {
                "DOTFILES_EXTERNAL_HOMEBREW_FILE"
            } else {
                "DOTFILES_BREWFILE_LOCAL"
            };
            assert!(
                run(
                    "apply",
                    &[(key, link.to_str().unwrap()), ("FAIL_CODE", "1")]
                )?
                .is_empty()
            );
            fs::remove_file(link)?;
        }
        fs::remove_file(validator)?;
        assert!(!run("apply", &[("FAIL_CODE", "1")])?.contains("trust"));
        fs::remove_file(config.join("external-homebrew.plist"))?;
        fs::write(config.join("profile"), "devbox personal\n")?;
        fs::write(
            root.join("Brewfile.local"),
            "brew \"local-tool\"\ncask \"local-app\"",
        )?;
        let cleanup = run("cleanup", &[])?;
        assert!(cleanup.contains("bundle cleanup --force --file ROOT/Brewfile.composed."));
        assert_eq!(
            fs::read_to_string(root.join("contract"))?,
            "tap \"example/tools\", trusted: true\nbrew \"git\"\n\n\n\nbrew \"local-tool\"\ncask \"local-app\"\n"
        );
        run("cleanup", &[("CLEANUP_EXIT", "23"), ("FAIL_CODE", "23")])?;
        assert!(!fs::read_dir(&root)?.any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("Brewfile.composed.")
        }));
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
    fn undeclared_external_commands_are_rejected_without_running() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let tool = root.path().join("managed tool");
        fs::write(&tool, "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$0.log\"\n")?;
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755))?;
        let name = "example/tap/managed-tool";
        let entry = || Capability::Command {
            package_type: "cask".into(),
            name: name.into(),
            path: tool.clone(),
            arguments: vec!["--label=hello | dünya".into(), " spaced value ".into()],
        };
        let validate = |items, declared: &str| {
            validated_skips(
                External {
                    version: 1,
                    capabilities: items,
                },
                Selection::Workstation,
                &[root.path().join("Brewfile")],
                |cmd| {
                    if cmd.get_program() == "brew" {
                        return Ok(crate::clients::Reply {
                            code: Some(0),
                            stdout: format!("{declared}\n"),
                            stderr: String::new(),
                        });
                    }
                    external_command(cmd)
                },
            )
        };
        let log = root.path().join("managed tool.log");
        let error = validate(vec![entry()], "another-tool").unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("Undeclared external package: {name}")
        );
        assert!(!log.try_exists()?);
        assert_eq!(
            validate(vec![entry()], name)?,
            BTreeMap::from([("HOMEBREW_BUNDLE_CASK_SKIP".into(), name.into())])
        );
        assert_eq!(
            fs::read_to_string(log)?,
            "--label=hello | dünya\n spaced value \n"
        );
        assert!(validate(vec![entry(), entry()], name).is_err());
        let mut too_many = entry();
        if let Capability::Command { arguments, .. } = &mut too_many {
            arguments.extend(["3".into(), "4".into()]);
        }
        assert!(validate(vec![too_many], name).is_err());
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o777))?;
        assert!(validate(vec![entry()], name).is_err());
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755))?;
        fs::write(&tool, "#!/bin/sh\nexit 23\n")?;
        assert!(validate(vec![entry()], name).is_err());
        Ok(())
    }

    #[test]
    fn bundle_checks_identifier_signature_and_signing_team() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("Managed Browser.app");
        fs::create_dir(&path)?;
        let validate = |team: &str, id: &str, signature: i32| {
            let external: External = serde_json::from_value(serde_json::json!({
                "version":1,
                "capabilities":[{
                    "validator":"bundle", "packageType":"cask", "name":"google-chrome", "path":path,
                    "bundleIdentifier":"com.example.ManagedBrowser", "teamIdentifier":team
                }]
            }))?;
            validated_skips(
                external,
                Selection::Workstation,
                &[root.path().join("Brewfile.workstation")],
                |cmd| {
                    let args: Vec<_> = cmd.get_args().collect();
                    let mut result = crate::clients::Reply {
                        code: Some(0),
                        stdout: String::new(),
                        stderr: String::new(),
                    };
                    match cmd.get_program().to_str().unwrap() {
                        "brew" => {
                            assert_eq!(&args[..4], ["bundle", "list", "--cask", "--file"]);
                            result.stdout = "google-chrome\n".into();
                        }
                        "/usr/libexec/PlistBuddy" => {
                            assert_eq!(args[1], "Print :CFBundleIdentifier");
                            result.stdout = id.into();
                        }
                        "/usr/bin/codesign" if args[0] == "--verify" => {
                            assert_eq!(&args[..3], ["--verify", "--deep", "--strict"]);
                            result.code = Some(signature);
                        }
                        "/usr/bin/codesign" => {
                            assert_eq!(args[0], "-dv");
                            let actual = if team == "not set" {
                                "not set"
                            } else {
                                "MANAGEDTEAM"
                            };
                            result.stderr = format!("TeamIdentifier={actual}\n");
                        }
                        _ => panic!(),
                    }
                    Ok(result)
                },
            )
        };
        let id = "com.example.ManagedBrowser";
        assert_eq!(
            validate("MANAGEDTEAM", id, 0)?,
            BTreeMap::from([("HOMEBREW_BUNDLE_CASK_SKIP".into(), "google-chrome".into())])
        );
        assert!(validate("WRONGTEAM", id, 0).is_err());
        assert!(validate("not set", id, 0).is_err());
        assert!(validate("MANAGEDTEAM", "com.example.Other", 0).is_err());
        assert!(validate("MANAGEDTEAM", id, 1).is_err());
        fs::remove_dir(&path)?;
        std::os::unix::fs::symlink(root.path(), &path)?;
        assert!(validate("MANAGEDTEAM", id, 0).is_err());
        Ok(())
    }

    #[test]
    fn reject_unknown_fields_and_unsafe_commands() -> io::Result<()> {
        let mut data = serde_json::json!({"validator":"command","packageType":"brew","name":"git","path":"/usr/bin/true","arguments":[]});
        let parse = |v: &serde_json::Value| serde_json::from_value::<Capability>(v.clone());
        parse(&data)?.validate(external_command)?;
        data["path"] = "relative".into();
        assert!(parse(&data)?.validate(external_command).is_err());
        data["extra"] = true.into();
        assert!(parse(&data).is_err());
        Ok(())
    }
}

#[cfg(test)]
mod layers;
