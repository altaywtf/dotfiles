use super::{Bot, Github, IO, checked, save};
use serde_json::json;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{env, fs};
use wait_timeout::ChildExt;

fn present(home: &Path, path: &Path, private: bool) -> Result<bool, &'static str> {
    let mut dir = home.to_owned();
    for part in path
        .parent()
        .ok_or(IO)?
        .strip_prefix(home)
        .map_err(|_| IO)?
        .components()
    {
        dir.push(part);
        if !checked(&dir, true).map_err(|_| IO)? {
            return Ok(false);
        }
    }
    if !checked(path, false).map_err(|_| IO)? {
        return Ok(false);
    }
    if private && fs::metadata(path).map_err(|_| IO)?.mode() & 0o077 != 0 {
        return Err(IO);
    }
    Ok(true)
}

fn normalized(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect()
}

fn verify(home: &Path, helper: &Path) -> Result<(), &'static str> {
    let failure = "gh-app-auth could not verify the key";
    let mut child = Command::new(helper)
        .env_clear()
        .env("HOME", home)
        .env("PATH", env::var_os("PATH").ok_or(IO)?)
        .args(["list", "--verify-keys"])
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| failure)?;
    match child.wait_timeout(Duration::from_secs(15)) {
        Ok(Some(status)) if status.success() => Ok(()),
        Ok(Some(_)) => Err(failure),
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            Err(failure)
        }
    }
}

pub(super) fn inspect(
    home: &Path,
    principal: &Bot,
    github: &Github,
    action: &str,
    completed: &mut Vec<&'static str>,
) -> Result<serde_json::Value, &'static str> {
    if !super::chars(&home.to_string_lossy(), "_./-")
        || checked(&home.join(".config/dotfiles/identity.json"), false).map_err(|_| IO)?
        || checked(&home.join(".gitconfig.local"), false).map_err(|_| IO)?
    {
        return Err("Use a separate service account for GitHub Apps");
    }
    if [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GIT_CONFIG_GLOBAL",
        "GH_CONFIG_DIR",
    ]
    .iter()
    .any(|k| env::var_os(k).is_some_and(|v| !v.is_empty()))
        || env::var_os("XDG_CONFIG_HOME")
            .is_some_and(|v| !v.is_empty() && Path::new(&v) != home.join(".config"))
    {
        return Err("Remove inherited GitHub credentials and configuration overrides");
    }
    let dir = home.join(".config/gh/extensions/gh-app-auth");
    let key = dir.join("keys").join(format!("{}.pem", principal.name));
    let helper = home.join(".local/share/gh/extensions/gh-app-auth/gh-app-auth");
    if !present(home, &key, true)?
        || !present(home, &helper, false)?
        || fs::metadata(&helper).map_err(|_| IO)?.mode() & 0o100 == 0
    {
        return Err("Provision the App PEM and gh-app-auth first");
    }
    let mut config = String::from("version: \"1.0\"\ngithub_apps:\n");
    for i in &github.installations {
        config.push_str(&format!("    - name: {}-{}\n      app_id: {}\n      installation_id: {}\n      private_key_path: {}\n      private_key_source: filesystem\n      patterns:\n",principal.name,i.account,github.app_id,i.id,key.display()));
        for p in &i.patterns {
            config.push_str(&format!("        - {p}\n"));
        }
        config.push_str("      priority: 5\n");
    }
    let files = [
        ("github.app", dir.join("config.yml"), config),
        (
            "git.helper",
            home.join(".config/git/github-app.gitconfig"),
            format!(
                "[credential \"https://github.com\"]\n\thelper =\n\thelper = !{} git-credential\n\tuseHttpPath = true\n",
                helper.display()
            ),
        ),
        (
            "git.author",
            home.join(".gitconfig"),
            format!(
                "[core]\n\tignorecase = false\n[user]\n\tname = {}[bot]\n\temail = {}\n[commit]\n\tgpgsign = false\n[tag]\n\tgpgsign = false\n[include]\n\tpath = ~/.config/git/github-app.gitconfig\n",
                principal.name, principal.email
            ),
        ),
    ];
    let mut missing = Vec::new();
    for (label, path, text) in files {
        if !present(home, &path, true)? {
            let mut parent = path.parent().ok_or(IO)?;
            while parent != home && !checked(parent, true).map_err(|_| IO)? {
                parent = parent.parent().ok_or(IO)?;
            }
            let directory = parent.canonicalize().map_err(|_| IO)?;
            if !checked(&directory, true).map_err(|_| IO)?
                || fs::metadata(directory).map_err(|_| IO)?.mode() & 0o700 != 0o700
            {
                return Err("Check destination directory permissions before setup");
            }
            missing.push((label, path, text));
        } else if normalized(&fs::read_to_string(&path).map_err(|_| IO)?) != normalized(&text) {
            return Err("Conflicting service configuration; review existing files");
        }
    }
    let mut planned = Vec::new();
    for (label, path, text) in missing {
        if action == "apply" {
            save(&path, &text, label, completed)?;
            if !present(home, &path, true)? || fs::read_to_string(&path).map_err(|_| IO)? != text {
                return Err("Conflicting service configuration; review existing files");
            }
        } else {
            planned.push(label);
        }
    }
    let status = if planned.is_empty() {
        verify(home, &helper)?;
        "ready"
    } else {
        "changes_required"
    };
    Ok(
        json!({"status":status,"principal":principal,"planned":planned,"completed":completed,"pending":[]}),
    )
}
