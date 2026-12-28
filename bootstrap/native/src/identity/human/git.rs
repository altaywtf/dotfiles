use super::*;
use crate::transaction::store;

fn fields<'a>(
    home: &Path,
    user: &'a Principal,
    paths: &'a Keys,
) -> Result<Vec<(&'static str, String)>> {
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
    let signers = home.join(".config/git/allowed_signers.local");
    let present = checked(&signers, false).map_err(|_| IO)?;
    if !has_git {
        return Ok(false);
    }
    let git = home.join(".gitconfig.local");
    let keys = run(
        home,
        "git",
        &["config", "--file", string(&git)?, "--name-only", "--list"],
    )?;
    if keys.lines().any(|line| {
        line != "safe.directory"
            && !expected
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(line))
    }) {
        return Err("Move custom settings out of ~/.gitconfig.local before managing it");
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
    let public = run(home, "ssh-keygen", &["-y", "-P", "", "-f", &paths.signing])?;
    let line = format!("{} {public}", user.email);
    Ok(fs::read_to_string(signers)
        .map_err(|_| IO)?
        .lines()
        .any(|s| s == line))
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

fn signers(home: &Path, user: &Principal, paths: &Keys) -> Result<String> {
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
            continue;
        }
        let key = git_value(home, &include, "user.signingkey")?;
        if key.is_empty() {
            continue;
        }
        let email = git_value(home, &include, "user.email")?;
        if email.is_empty() || email.chars().any(char::is_whitespace) {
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

pub(super) fn configure(home: &Path, user: &Principal, paths: &Keys) -> Result<()> {
    let state = crate::inspect(home).map_err(|_| IO)?;
    if state.pending.is_some() || state.recorded == Some(crate::Selection::Agent) {
        return Err("A settled human profile is required");
    }
    check_local(home)?;
    let contents = signers(home, user, paths)?;
    let mut settings = fields(home, user, paths)?;
    if cfg!(target_os = "macos")
        && matches!(
            state.recorded,
            Some(crate::Selection::Devbox | crate::Selection::DevboxPersonal)
        )
    {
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
    store(home, ".gitconfig.local", &fs::read(file).map_err(|_| IO)?).map_err(|_| IO)
}
