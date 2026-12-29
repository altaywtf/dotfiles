use super::*;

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
    fs::write(home.join(".gitconfig"), "[gpg]\nformat = ssh\n[include]\npath = ~/.gitconfig.local\n[include]\npath = ~/.config/git/identities\n").unwrap();
    let signer = home.join(".local/libexec/dotfiles/git-ssh-sign-agentless");
    fs::copy("../../chezmoi/private_dot_local/private_libexec/private_dotfiles/private_executable_git-ssh-sign-agentless", &signer).unwrap();
    fs::set_permissions(&signer, fs::Permissions::from_mode(0o700)).unwrap();
    let ssh = home.join(".ssh/config");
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
    fs::write(
        home.join(".ssh/config.local"),
        "Host *\n  IdentityAgent /example/unused.sock\n  CanonicalizeHostname yes\n",
    )
    .unwrap();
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
    let configure = |path: &Path| {
        let mut cmd = isolated(home, env!("CARGO_BIN_EXE_dotfiles"));
        #[cfg(target_os = "linux")]
        cmd.env("TMPDIR", "/dev/shm");
        cmd.env("GIT_USER_NAME", "Example User")
            .env("GIT_USER_EMAIL", "example@example.org")
            .env("GIT_SSH_IDENTITY_FILE", path)
            .env("GIT_SIGNING_KEY", path)
            .args([
                "identity",
                "configure-git",
                "--profile",
                "workstation personal",
            ])
            .output()
            .unwrap()
    };
    for path in [&encrypted, &home.join(".ssh/invalid")] {
        if path != &encrypted {
            fs::write(path, "fixture-secret").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let out = configure(path);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stderr.is_empty());
        assert!(!String::from_utf8_lossy(&out.stdout).contains("fixture-secret"));
        assert!(!home.join(".gitconfig.local").exists());
    }
    assert!(configure(&key).status.success());
    let github = home.join(".ssh/github.config");
    let original = fs::read_to_string(&github).unwrap();
    assert_eq!(original.matches("# dotfiles: github-ssh begin").count(), 1);
    let identities = home.join(".config/git/identities");
    let include = format!(
        "[includeIf \"gitdir:{}/work/\"]\npath = work\n",
        home.display()
    );
    fs::write(&identities, &include).unwrap();
    fs::write(
        home.join(".config/git/work"),
        "[user]\nname = Work User\nemail = work@example.org\nsigningkey = ~/.ssh/work\n",
    )
    .unwrap();
    assert!(configure(&key).status.success());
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
    }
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
