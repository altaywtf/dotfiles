use super::{
    PluginMode, capture,
    rules::{Markets, private},
};
use crate::{catalog::Plugin, checked};
use std::{
    collections::BTreeSet,
    io::{self, Error},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Default)]
pub(super) struct Checkouts {
    updated: BTreeSet<String>,
}

impl Checkouts {
    pub(super) fn resolve(
        &mut self,
        home: &Path,
        plugin: &Plugin,
        mode: PluginMode,
    ) -> io::Result<PathBuf> {
        let update = mode == PluginMode::Update && !self.updated.contains(&plugin.marketplace_id);
        let base = root(home, plugin, mode == PluginMode::Check, update)?;
        if update {
            self.updated.insert(plugin.marketplace_id.clone());
        }
        if base.join("plugin.json").try_exists()? {
            Ok(base)
        } else {
            Markets::local_plugin(&base, plugin)?
                .ok_or_else(|| Error::other("Missing plugin manifest"))
        }
    }
}

fn git(home: &Path, dir: &Path, args: &[&str]) -> io::Result<String> {
    // Set the mask in the child only, including files created by fast-forwards.
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "umask 077; exec git \"$@\"", "plugin-git"]);
    #[cfg(test)]
    cmd.env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1");
    cmd.current_dir(dir)
        .env("HOME", home)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "/usr/bin/false")
        // Keep the user's SSH command but route even /dev/tty prompts to failure.
        .env("SSH_ASKPASS", "/usr/bin/false")
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args(args);
    let out = capture(&mut cmd, "Plugin Git")?;
    if out.code != Some(0) {
        // Git diagnostics can contain credentials from rewritten URLs.
        return Err(out.failure(&format!("Plugin checkout: git {}", args[0])));
    }
    Ok(out.stdout)
}

pub(super) fn base(home: &Path, p: &Plugin) -> PathBuf {
    let source = Path::new(&p.marketplace);
    if source.is_absolute() {
        source.into()
    } else {
        home.join(".local/share/agent-plugins")
            .join(&p.marketplace_id)
    }
}

pub(super) fn root(home: &Path, p: &Plugin, check: bool, update: bool) -> io::Result<PathBuf> {
    let source = p.marketplace.as_str();
    if Path::new(source).is_absolute() {
        return Ok(source.into());
    }
    // The catalog validates the source and marketplace ID before dispatch.
    if source.contains(['?', '#']) || source.chars().any(char::is_control) {
        return Err(Error::other("Invalid plugin checkout URL"));
    }
    let url = if source.contains(':') {
        source.to_owned()
    } else {
        let repo = source.strip_suffix(".git").unwrap_or(source);
        format!("https://github.com/{repo}.git")
    };
    let dir = base(home, p);
    let parent = home.join(".local/share/agent-plugins");
    let problem =
        |reason: &str| Error::other(format!("Plugin checkout {}: {reason}", p.marketplace_id));
    let missing = !checked(&parent, true)? || !checked(&dir, true)?;
    if missing {
        if check {
            return Err(problem("missing"));
        }
        private(&parent)?;
        let stage = tempfile::tempdir_in(&parent)?;
        git(
            home,
            stage.path(),
            &["clone", "--origin", "origin", "--", &url, "checkout"],
        )?;
        std::fs::rename(stage.path().join("checkout"), &dir)?;
    }
    if !checked(&dir.join(".git"), true)? {
        return Err(problem("expected a Git checkout"));
    }
    let run = |args: &[&str]| git(home, &dir, args);
    // Compare the stored URL before Git applies the user's insteadOf rules.
    if run(&["config", "--get-all", "remote.origin.url"])? != format!("{url}\n") {
        return Err(problem("unexpected origin"));
    }
    if !run(&["status", "--porcelain", "--untracked-files=all"])?.is_empty() {
        return Err(problem("local changes"));
    }
    let branch = run(&["symbolic-ref", "HEAD"])?;
    let remote = run(&["symbolic-ref", "refs/remotes/origin/HEAD"])?;
    if branch.strip_prefix("refs/heads/") != remote.strip_prefix("refs/remotes/origin/") {
        return Err(problem("unexpected branch"));
    }
    let upstream = "refs/remotes/origin/HEAD";
    if update && !check && !missing {
        run(&["fetch", "--no-tags", "origin"])?;
    }
    // A concurrent fetch can advance origin/HEAD before the worktree moves.
    run(&["merge-base", "--is-ancestor", "HEAD", upstream])?;
    if update && !check && !missing {
        run(&["merge", "--ff-only", "--no-overwrite-ignore", upstream])?;
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn plugin() -> Plugin {
        Plugin {
            name: "sample".into(),
            marketplace: "example/plugins".into(),
            marketplace_id: "sample-market".into(),
        }
    }

    #[test]
    fn local_sources_need_no_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let mut p = plugin();
        p.marketplace = home.display().to_string();
        assert_eq!(root(home, &p, true, true).unwrap(), home);
        assert!(!home.join(".local").exists());
    }

    #[test]
    fn checks_offline_and_only_fast_forwards_clean_matching_clones() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let p = plugin();
        let repo = home.join("source");
        fs::create_dir(&repo).unwrap();
        fs::write(
            home.join(".gitconfig"),
            format!(
                "[user]\nname = Test\nemail = test@example.org\n[clone]\ndefaultRemoteName = upstream\n\
                 [url \"{}\"]\ninsteadOf = https://github.com/example/plugins.git\n",
                repo.display()
            ),
        )
        .unwrap();
        let source = |args: &[&str]| git(home, &repo, args).unwrap();
        source(&["init", "-b", "main"]);
        let commit = |text: &str| {
            fs::write(repo.join("rule"), text).unwrap();
            source(&["add", "rule"]);
            source(&["commit", "-m", text]);
        };
        commit("first");
        assert!(root(home, &p, true, true).is_err());
        assert!(!home.join(".local").exists());
        let dir = root(home, &p, false, false).unwrap();
        assert_eq!(dir, home.join(".local/share/agent-plugins/sample-market"));
        let offline = home.join("offline");
        fs::rename(&repo, &offline).unwrap();
        root(home, &p, true, true).unwrap();
        root(home, &p, false, false).unwrap();
        fs::rename(&offline, &repo).unwrap();

        commit("second");
        let rule = dir.join("rule");
        git(home, &dir, &["fetch", "origin"]).unwrap();
        root(home, &p, true, false).unwrap();
        assert_eq!(fs::read_to_string(&rule).unwrap(), "first");
        fs::write(&rule, "mine").unwrap();
        assert!(root(home, &p, false, true).is_err());
        assert_eq!(fs::read_to_string(&rule).unwrap(), "mine");
        fs::write(&rule, "first").unwrap();
        root(home, &p, false, true).unwrap();
        root(home, &p, true, false).unwrap();
        assert_eq!(fs::read_to_string(&rule).unwrap(), "second");

        source(&["reset", "--hard", "HEAD~"]);
        commit("diverged");
        assert!(root(home, &p, false, true).is_err());
        assert_eq!(fs::read_to_string(&rule).unwrap(), "second");
        git(home, &dir, &["remote", "set-url", "origin", "unexpected"]).unwrap();
        assert!(
            root(home, &p, true, false)
                .unwrap_err()
                .to_string()
                .contains("unexpected origin")
        );
    }
}
