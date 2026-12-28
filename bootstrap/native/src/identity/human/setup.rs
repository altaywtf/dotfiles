use super::*;
use crate::Selection;

pub(in crate::identity) fn configure_git(
    home: &Path,
    options: &[String],
    completed: &mut Vec<&'static str>,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Value> {
    let _lock = crate::transaction::Lock::acquire(home, std::time::Duration::ZERO)
        .map_err(|_| "Cannot lock the profile for Git setup")?;
    let state = crate::inspect(home).map_err(|_| IO)?;
    let Some(profile) = state
        .recorded
        .filter(|p| *p != Selection::Agent && state.pending.is_none())
    else {
        return Err("A settled human profile is required");
    };
    match options {
        [] => (),
        [flag, value] if flag == "--profile" => {
            if *value != profile.name() {
                return Err("--profile must match the saved profile");
            }
        }
        _ => return Err("identity configure-git [--profile PROFILE]"),
    }
    for file in [
        ".config/dotfiles/identity.toml",
        ".config/dotfiles/identity.json",
        ".config/git/github-app.gitconfig",
    ] {
        if checked(&home.join(file), false).map_err(|_| IO)? {
            return Err("Existing managed identity; use identity apply");
        }
    }
    let user = Principal {
        name: env("GIT_USER_NAME").ok_or("Set GIT_USER_NAME")?,
        email: env("GIT_USER_EMAIL").ok_or("Set GIT_USER_EMAIL")?,
    };
    if !user.valid() || user.name.trim() != user.name || user.name.chars().any(char::is_control) {
        return Err("Invalid GIT_USER_NAME or GIT_USER_EMAIL");
    }
    let paths = Keys {
        signing: ssh_path(home, &env("GIT_SIGNING_KEY").ok_or("Set GIT_SIGNING_KEY")?)?,
        authentication: ssh_path(
            home,
            &env("GIT_SSH_IDENTITY_FILE").ok_or("Set GIT_SSH_IDENTITY_FILE")?,
        )?,
    };
    for dir in [".local", ".local/libexec", ".local/libexec/dotfiles"] {
        checked(&home.join(dir), true).map_err(|_| IO)?;
    }
    github_settings(home, true)?;
    for path in [&paths.signing, &paths.authentication] {
        if !private(Path::new(path))? {
            return Err("Missing SSH private key");
        }
        key_pair(home, path, &PathBuf::from(format!("{path}.pub")))?;
    }
    git::configure(home, &user, &paths, Some(profile))?;
    completed.push("git.configure");
    Ok(json!({"status":"ready","profile":profile,"completed":completed}))
}

#[cfg(test)]
mod tests;
