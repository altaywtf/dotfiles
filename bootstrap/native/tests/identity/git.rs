use super::*;

#[cfg(feature = "test-chezmoi")]
fn devbox_ssh(home: &Path, os: Option<&str>) -> String {
    let source = Path::new("../../chezmoi").canonicalize().unwrap();
    let mut data = json!({
        "temporarySource": false,
        "profile": {
            "personal": false, "devbox": true, "workstation": false, "managed": false,
            "personalHost": false, "tailscale": true, "agent": false
        }
    });
    if let Some(os) = os {
        data["chezmoi"] = json!({"os": os});
    }
    let out = isolated(home, "chezmoi")
        .arg("--source")
        .arg(&source)
        .arg("--destination")
        .arg(home)
        .arg("--override-data")
        .arg(data.to_string())
        .arg("cat")
        .arg(home.join(".ssh/config"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{os:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[cfg(feature = "test-chezmoi")]
#[test]
fn rendered_devbox_ssh_uses_the_same_includes_on_both_platforms() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    for os in ["darwin", "linux"] {
        let rendered = devbox_ssh(&home, Some(os));
        assert_eq!(
            rendered.lines().next(),
            Some("Include ~/.ssh/github.config")
        );
        assert!(
            rendered
                .lines()
                .any(|line| line == "Include ~/.ssh/config.d/*.conf")
        );
        assert!(!rendered.contains("colima"));
    }
}

fn signed_commit(home: &Path, repo: &str, key: &Path, name: &str, email: &str) {
    let git = |args: &[&str]| {
        let out = isolated(home, "git")
            .args(["-C", repo])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{repo}: {args:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    fs::write(
        home.join(repo).join("proof.txt"),
        "synthetic signing fixture\n",
    )
    .unwrap();
    git(&["add", "proof.txt"]);
    git(&["commit", "-q", "-m", "test: verify isolated signing"]);
    git(&["verify-commit", "HEAD"]);
    let out = isolated(home, "/usr/bin/ssh-keygen")
        .arg("-lf")
        .arg(key)
        .output()
        .unwrap();
    assert!(out.status.success());
    let public = String::from_utf8(out.stdout).unwrap();
    let expected = public.split_whitespace().nth(1).unwrap();
    assert_eq!(
        git(&["log", "-1", "--format=%an|%ae|%G?|%GF"]).trim(),
        format!("{name}|{email}|G|{expected}")
    );
}

#[test]
fn explicit_setup_keeps_directory_authors_and_ssh_aliases_separate() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let home = home.as_path();
    for dir in [
        ".ssh/config.d",
        ".config/dotfiles",
        ".config/git",
        ".local/libexec/dotfiles",
    ] {
        fs::create_dir_all(home.join(dir)).unwrap();
    }
    fs::write(
        home.join(".config/dotfiles/profile"),
        "workstation personal\n",
    )
    .unwrap();
    let global = home.join(".gitconfig");
    fs::write(
        &global,
        "[gpg]\nformat = ssh\n[include]\npath = ~/.gitconfig.local\n",
    )
    .unwrap();
    let signer = home.join(".local/libexec/dotfiles/git-ssh-sign-agentless");
    fs::copy("../../chezmoi/private_dot_local/private_libexec/private_dotfiles/private_executable_git-ssh-sign-agentless", &signer).unwrap();
    fs::set_permissions(&signer, fs::Permissions::from_mode(0o700)).unwrap();
    let ssh = home.join(".ssh/config");
    #[cfg(feature = "test-chezmoi")]
    let template = devbox_ssh(home, None);
    #[cfg(not(feature = "test-chezmoi"))]
    let template = fs::read_to_string("../../chezmoi/private_dot_ssh/private_config.tmpl").unwrap();
    assert_eq!(
        template.lines().next(),
        Some("Include ~/.ssh/github.config")
    );
    assert!(
        template
            .lines()
            .any(|line| line == "Include ~/.ssh/config.d/*.conf")
    );
    assert!(!template.contains("colima"));
    fs::write(
        &ssh,
        template.replace("~/.ssh", home.join(".ssh").to_str().unwrap()),
    )
    .unwrap();
    let local = home.join(".ssh/config.local");
    let unrelated = "Host unrelated.example\n  User example\n\nHost *\n  IdentityAgent /example/unused.sock\n  IdentityFile /example/unused-key\n";
    fs::write(&local, unrelated).unwrap();
    let work_key = home.join(".ssh/work");
    let key = home.join(".ssh/signing");
    let encrypted = home.join(".ssh/encrypted");
    for (path, passphrase) in [
        (&work_key, ""),
        (&key, ""),
        (&encrypted, "fixture-passphrase"),
    ] {
        let generated = isolated(home, "ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", passphrase, "-f"])
            .arg(path)
            .output()
            .unwrap();
        assert!(generated.status.success());
    }
    let configure = |path: &Path, profile: &str| {
        let mut cmd = isolated(home, env!("CARGO_BIN_EXE_dotfiles"));
        #[cfg(target_os = "linux")]
        cmd.env("TMPDIR", "/dev/shm");
        cmd.env("GIT_USER_NAME", "Example User")
            .env("GIT_USER_EMAIL", "example@example.org")
            .env("GIT_SSH_IDENTITY_FILE", path)
            .env("GIT_SIGNING_KEY", path)
            .args(["identity", "configure-git", "--profile", profile])
            .output()
            .unwrap()
    };
    let invalid = home.join(".ssh/invalid");
    fs::copy(home.join(".ssh/signing.pub"), home.join(".ssh/invalid.pub")).unwrap();
    fs::write(&invalid, "fixture-secret").unwrap();
    fs::set_permissions(&invalid, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
    for (path, diagnostic) in [
        (&encrypted, "must be an unencrypted SSH private key"),
        (&invalid, "file is not an SSH private key"),
        (&key, "permissions must be owner-only"),
    ] {
        let out = configure(path, "workstation personal");
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stderr.is_empty());
        assert!(!String::from_utf8_lossy(&out.stdout).contains("fixture-secret"));
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(report["error"].as_str().unwrap().contains(diagnostic));
        assert_eq!(report["completed"], json!([]));
        assert!(!home.join(".gitconfig.local").exists());
    }
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(configure(&key, "workstation personal").status.success());
    for (field, expected) in [("user.signingkey", &key), ("gpg.ssh.program", &signer)] {
        let program = isolated(home, "git")
            .args(["config", "--file", ".gitconfig.local", "--get", field])
            .output()
            .unwrap();
        assert!(program.status.success());
        assert_eq!(
            String::from_utf8(program.stdout).unwrap().trim(),
            expected.to_str().unwrap()
        );
    }
    assert!(
        fs::read_to_string(&signer)
            .unwrap()
            .lines()
            .any(|line| line == "unset SSH_AUTH_SOCK")
    );
    let github = home.join(".ssh/github.config");
    let original = fs::read_to_string(&github).unwrap();
    assert_eq!(
        original
            .lines()
            .filter(|line| *line == "# dotfiles: github-ssh begin")
            .count(),
        1
    );
    let profile = home.join(".config/dotfiles/profile");
    fs::write(&profile, "workstation\n").unwrap();
    assert!(configure(&key, "workstation").status.success());
    assert_eq!(fs::read_to_string(&github).unwrap(), original);
    assert_eq!(fs::read_to_string(&local).unwrap(), unrelated);
    let effective = isolated(home, "ssh")
        .arg("-F")
        .arg(&ssh)
        .args(["-G", "github.com"])
        .output()
        .unwrap();
    assert!(effective.status.success());
    let effective = String::from_utf8(effective.stdout).unwrap();
    assert!(effective.lines().any(|line| line == "identityagent none"));
    assert!(
        effective
            .lines()
            .any(|line| line == format!("identityfile {}", key.display()))
    );
    assert!(
        isolated(home, "git")
            .args(["init", "-q", "proof"])
            .status()
            .unwrap()
            .success()
    );
    signed_commit(home, "proof", &key, "Example User", "example@example.org");
    fs::write(&profile, "workstation personal\n").unwrap();
    let identities = home.join(".config/git/identities");
    let include = format!(
        "[includeIf \"gitdir:{}/work/\"]\npath = work\n[includeIf \"gitdir:~/absent/\"]\npath = absent\n",
        home.display()
    );
    fs::write(&identities, &include).unwrap();
    fs::write(
        home.join(".config/git/work"),
        "[user]\nname = Work User\nemail = work@example.org\nsigningkey = ~/.ssh/work\n",
    )
    .unwrap();
    assert!(
        isolated(home, "git")
            .args(["config", "--global", "--add", "include.path"])
            .arg(&identities)
            .status()
            .unwrap()
            .success()
    );
    let rerun = configure(&key, "workstation personal");
    assert!(rerun.status.success());
    assert_eq!(
        String::from_utf8(rerun.stderr).unwrap(),
        format!(
            "warning: directory identity include file is missing: {}/.config/git/absent\n",
            home.display()
        )
    );
    let allowed = fs::read_to_string(home.join(".config/git/allowed_signers.local")).unwrap();
    assert!(
        allowed
            .lines()
            .any(|line| line.starts_with("work@example.org ssh-ed25519 "))
    );
    assert_eq!(fs::read_to_string(&github).unwrap(), original);
    assert_eq!(fs::read_to_string(identities).unwrap(), include);
    for (repo, name, email, signing) in [
        (
            "personal",
            "Example User",
            "example@example.org",
            key.to_str().unwrap(),
        ),
        ("work", "Work User", "work@example.org", "~/.ssh/work"),
    ] {
        assert!(
            isolated(home, "git")
                .args(["init", "-q", repo])
                .status()
                .unwrap()
                .success()
        );
        for (field, expected) in [
            ("user.name", name),
            ("user.email", email),
            ("user.signingkey", signing),
        ] {
            let out = isolated(home, "git")
                .args(["-C", repo, "config", "--get", field])
                .output()
                .unwrap();
            assert!(out.status.success());
            assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), expected);
        }
        signed_commit(
            home,
            repo,
            if repo == "work" { &work_key } else { &key },
            name,
            email,
        );
    }
    fs::write(&local, "Host *\n  CanonicalizeHostname yes\n").unwrap();
    fs::write(home.join(".ssh/config.d/github-work.conf"), format!("Host github-work\n  HostName github.com\n  User git\n  CanonicalizeHostname no\n  IdentityFile {}\n  IdentitiesOnly yes\n  IdentityAgent none\n", work_key.display())).unwrap();
    for (host, expected) in [("github.com", key), ("github-work", work_key)] {
        let out = isolated(home, "ssh")
            .arg("-F")
            .arg(&ssh)
            .args(["-G", host])
            .output()
            .unwrap();
        assert!(out.status.success());
        let config = String::from_utf8(out.stdout).unwrap();
        assert!(config.lines().any(|l| l == "identityagent none"));
        assert!(config.lines().any(|l| l == "hostname github.com"));
        assert_eq!(
            config
                .lines()
                .filter_map(|l| l.strip_prefix("identityfile "))
                .collect::<Vec<_>>(),
            vec![expected.to_str().unwrap()]
        );
    }
}
