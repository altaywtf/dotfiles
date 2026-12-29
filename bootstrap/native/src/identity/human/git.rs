use super::*;
use crate::transaction::store;

fn fields<'a>(
    home: &Path,
    user: &'a Principal,
    paths: &'a Keys,
) -> Result<Vec<(&'static str, String)>> {
    for dir in [".local", ".local/libexec", ".local/libexec/dotfiles"] {
        checked(&home.join(dir), true).map_err(|_| IO)?;
    }
    let signer = home.join(".local/libexec/dotfiles/git-ssh-sign-agentless");
    if !checked(&signer, false).map_err(|_| IO)?
        || fs::metadata(&signer).map_err(|_| IO)?.mode() & 0o100 == 0
    {
        return Err("Missing Git signer; apply a dotfiles profile first");
    }
    Ok(vec![
        ("user.name", user.name.clone()),
        ("user.email", user.email.clone()),
        ("user.signingkey", paths.signing.clone()),
        ("commit.gpgsign", "true".into()),
        ("tag.gpgsign", "true".into()),
        ("gpg.ssh.program", string(&signer)?.into()),
        (
            "gpg.ssh.allowedSignersFile",
            string(&home.join(".config/git/allowed_signers.local"))?.into(),
        ),
    ])
}

pub(super) fn ready(
    home: &Path,
    user: &Principal,
    paths: &Keys,
    config: &str,
    has_git: bool,
) -> Result<bool> {
    let expected = fields(home, user, paths)?;
    let allowed = home.join(".config/git/allowed_signers.local");
    let present = checked(&allowed, false).map_err(|_| IO)?;
    if !has_git {
        return Ok(false);
    }
    let git = home.join(".gitconfig.local");
    let trust = check_settings(home, &git, &expected, false)?;
    let devbox = crate::inspect(home)
        .map_err(|_| IO)?
        .recorded
        .is_some_and(homebrew);
    if matches!(
        (trust, devbox),
        (Trust::Devbox, false) | (Trust::Absent, true)
    ) {
        return Ok(false);
    }
    if !present
        || config != github_config(&paths.authentication)
        || !private(Path::new(&paths.signing))?
    {
        return Ok(false);
    }
    for (name, value) in expected {
        if git_value(home, &git, name)? != value {
            return Ok(false);
        }
    }
    check_local(home)?;
    let current = fs::read_to_string(allowed).map_err(|_| IO)?;
    Ok(signers(home, user, paths, false)?
        .lines()
        .all(|expected| current.lines().any(|line| line == expected)))
}

#[derive(PartialEq)]
enum Trust {
    Absent,
    Manual,
    Devbox,
}

fn check_settings(
    home: &Path,
    git: &Path,
    expected: &[(&str, String)],
    writing: bool,
) -> Result<Trust> {
    let keys = run(
        home,
        "git",
        &["config", "--file", string(git)?, "--name-only", "--list"],
    )?;
    let mut seen = std::collections::HashSet::new();
    for line in keys.lines() {
        let known = if line == "safe.directory" {
            !writing
                || (cfg!(target_os = "macos") && git_value(home, git, line)? == "/opt/homebrew")
        } else {
            expected
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(line))
        };
        if !known || (!seen.insert(line.to_ascii_lowercase()) && writing) {
            return Err("Move custom settings out of ~/.gitconfig.local before managing it");
        }
    }
    if !seen.contains("safe.directory") {
        return Ok(Trust::Absent);
    }
    if fs::read_to_string(git)
        .map_err(|_| IO)?
        .contains(DEVBOX_TRUST)
    {
        Ok(Trust::Devbox)
    } else {
        Ok(Trust::Manual)
    }
}

fn check_local(home: &Path) -> Result<()> {
    let local = home.join(".ssh/config.local");
    if !checked(&local, false).map_err(|_| IO)? {
        return Ok(());
    }
    let mut managed = false;
    for line in fs::read_to_string(local).map_err(|_| IO)?.lines() {
        match line {
            "# dotfiles: github-ssh begin" if !managed => managed = true,
            "# dotfiles: github-ssh end" if managed => managed = false,
            "# dotfiles: github-ssh begin" | "# dotfiles: github-ssh end" => {
                return Err("Malformed SSH markers");
            }
            _ if !managed => {
                let body = line.split('#').next().unwrap_or_default();
                let mut words = body
                    .split(|c: char| c.is_whitespace() || c == '=')
                    .filter(|s| !s.is_empty());
                if words.next().is_some_and(|s| s.eq_ignore_ascii_case("host"))
                    && words.any(|s| s.trim_matches('"').eq_ignore_ascii_case("github.com"))
                {
                    return Err("Review unmanaged Host github.com in ~/.ssh/config.local");
                }
            }
            _ => (),
        }
    }
    if managed {
        return Err("Malformed SSH markers");
    }
    Ok(())
}

fn resolve(home: &Path, source: &Path, value: &str) -> Result<PathBuf> {
    Ok(source.parent().ok_or(IO)?.join(expand(home, value)))
}

fn signers(home: &Path, user: &Principal, paths: &Keys, warn_missing: bool) -> Result<String> {
    let public = run(home, "ssh-keygen", &["-y", "-P", "", "-f", &paths.signing])?;
    let mut entries = format!("{} {public}\n", user.email);
    let identities = home.join(".config/git/identities");
    if !checked(&identities, false).map_err(|_| IO)? {
        return Ok(entries);
    }
    let listed = run(
        home,
        "git",
        &[
            "config",
            "--file",
            string(&identities)?,
            "--null",
            "--get-regexp",
            r"^includeif\..*\.path$",
        ],
    )?;
    for entry in listed.split_terminator('\0') {
        let (_, value) = entry.split_once('\n').ok_or(IO)?;
        let include = resolve(home, &identities, value)?;
        if !checked(&include, false).map_err(|_| IO)? {
            if warn_missing {
                eprintln!(
                    "warning: directory identity include file is missing: {}",
                    include.to_string_lossy().escape_debug()
                );
            }
            continue;
        }
        let key = git_value(home, &include, "user.signingkey")?;
        if key.is_empty() {
            continue;
        }
        let email = git_value(home, &include, "user.email")?;
        if !crate::identity::valid_email(&email) {
            return Err("Check directory identity email");
        }
        let path = resolve(home, &include, &key)?;
        let public = if let Some(inline) = key.strip_prefix("key::") {
            inline.trim().to_owned()
        } else if key.ends_with(".pub") && checked(&path, false).map_err(|_| IO)? {
            fs::read_to_string(path).map_err(|_| IO)?.trim().to_owned()
        } else if private(&path)? {
            run(home, "ssh-keygen", &["-y", "-P", "", "-f", string(&path)?])?
        } else {
            return Err("Missing directory signing key");
        };
        if public.is_empty() || public.contains(['\r', '\n']) {
            return Err("Check directory signing key");
        }
        entries.push_str(&format!("{email} {public}\n"));
    }
    Ok(entries)
}

const DEVBOX_TRUST: &str = "[safe]\n\tdirectory = /opt/homebrew # dotfiles: devbox\n";

fn homebrew(selection: crate::Selection) -> bool {
    cfg!(target_os = "macos")
        && matches!(
            selection,
            crate::Selection::Devbox | crate::Selection::DevboxPersonal
        )
}

pub(super) fn configure(
    home: &Path,
    user: &Principal,
    paths: &Keys,
    profile: Option<crate::Selection>,
) -> Result<()> {
    let state = crate::inspect(home).map_err(|_| IO)?;
    if state.pending.is_some() || state.recorded == Some(crate::Selection::Agent) {
        return Err("A settled human profile is required");
    }
    check_local(home)?;
    let contents = signers(home, user, paths, profile.is_some())?;
    let mut settings = fields(home, user, paths)?;
    if profile.is_some() && profile != state.recorded {
        return Err("Profile changed during Git setup");
    }
    checked(&home.join(".config/git/allowed_signers.local"), false).map_err(|_| IO)?;
    let git = home.join(".gitconfig.local");
    let manual_trust = checked(&git, false).map_err(|_| IO)?
        && check_settings(home, &git, &settings, true)? == Trust::Manual;
    if manual_trust {
        settings.push(("safe.directory", "/opt/homebrew".into()));
    }
    let scratch = tempfile::tempdir().map_err(|_| IO)?;
    let file = scratch.path().join("gitconfig");
    for (name, value) in settings {
        run(
            home,
            "git",
            &["config", "--file", string(&file)?, name, &value],
        )?;
    }
    let mut config = fs::read(file).map_err(|_| IO)?;
    if !manual_trust && state.recorded.is_some_and(homebrew) {
        config.extend_from_slice(DEVBOX_TRUST.as_bytes());
    }
    let dir = home.join(".config/git");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|_| IO)?;
    let ssh = home.join(".ssh");
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).map_err(|_| IO)?;
    store(
        &ssh,
        "github.config",
        github_config(&paths.authentication).as_bytes(),
    )
    .map_err(|_| IO)?;
    store(&dir, "allowed_signers.local", contents.as_bytes()).map_err(|_| IO)?;
    store(home, ".gitconfig.local", &config).map_err(|_| IO)
}
