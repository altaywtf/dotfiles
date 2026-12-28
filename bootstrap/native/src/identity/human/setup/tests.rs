use super::*;
use std::os::unix::fs::symlink;

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    for folder in [".config/dotfiles", ".local/libexec/dotfiles", ".ssh"] {
        fs::create_dir_all(home.join(folder)).unwrap();
    }
    fs::write(home.join(".config/dotfiles/profile"), "devbox personal\n").unwrap();
    let signer = home.join(".local/libexec/dotfiles/git-ssh-sign-agentless");
    fs::write(&signer, "").unwrap();
    fs::set_permissions(signer, fs::Permissions::from_mode(0o700)).unwrap();
    for key in ["auth", "sign"] {
        let path = home.join(".ssh").join(key);
        generate(home, &path, Some(key)).unwrap();
    }
    dir
}

fn setup(home: &Path, options: &[&str], change: Option<(&str, &str)>) -> Result<Value> {
    let args = options.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    configure_git(home, &args, &mut Vec::new(), |key| {
        if let Some((name, value)) = change
            && key == name
        {
            return Some(value.into());
        }
        match key {
            "GIT_USER_NAME" => Some("Example User".into()),
            "GIT_USER_EMAIL" => Some("user@example.com".into()),
            "GIT_SIGNING_KEY" => Some(home.join(".ssh/sign").display().to_string()),
            "GIT_SSH_IDENTITY_FILE" => Some("~/.ssh/auth".into()),
            _ => None,
        }
    })
}

#[test]
fn explicit_git_only_refreshes_directory_signers() {
    let dir = fixture();
    let home = dir.path();
    let key = home.join(".ssh/sign");
    let before = fs::read(&key).unwrap();
    let report = setup(home, &["--profile", "devbox personal"], None).unwrap();
    assert_eq!(report["status"], "ready");
    let git = home.join(".gitconfig.local");
    assert_eq!(git_value(home, &git, "user.name").unwrap(), "Example User");
    assert_eq!(
        git_value(home, &git, "user.signingkey").unwrap(),
        string(&key).unwrap()
    );
    assert_eq!(git_value(home, &git, "commit.gpgsign").unwrap(), "true");
    assert_eq!(
        github_settings(home, true).unwrap(),
        github_config(string(&home.join(".ssh/auth")).unwrap())
    );
    let signers = home.join(".config/git/allowed_signers.local");
    assert!(
        fs::read_to_string(&signers)
            .unwrap()
            .starts_with("user@example.com ssh-ed25519 ")
    );
    fs::write(
        home.join(".config/git/identities"),
        "[includeIf \"gitdir:~/work/\"]\npath = work\n",
    )
    .unwrap();
    fs::write(
        home.join(".config/git/work"),
        "[user]\nemail = work@example.com\nsigningkey = ~/.ssh/auth\n",
    )
    .unwrap();
    setup(home, &[], Some(("GIT_SSH_IDENTITY_FILE", "~/.ssh/sign"))).unwrap();
    assert!(
        fs::read_to_string(signers)
            .unwrap()
            .contains("\nwork@example.com ssh-ed25519 ")
    );
    assert_eq!(fs::read(key).unwrap(), before);
    for path in [
        ".config/fnox",
        ".config/dotfiles/identity.toml",
        ".config/dotfiles/identity.json",
        ".ssh/sign.pub",
    ] {
        assert!(!home.join(path).exists());
    }
}

#[test]
fn requires_settled_matching_human_profile_and_explicit_input() {
    let dir = fixture();
    let home = dir.path();
    for options in [&["--profile", "devbox"][..], &["--profile"], &["--unknown"]] {
        assert!(setup(home, options, None).is_err());
    }
    for change in [
        ("GIT_USER_NAME", "Example\nUser"),
        ("GIT_USER_EMAIL", "*@example.com"),
        ("GIT_SIGNING_KEY", "~/.ssh/../sign"),
        ("GIT_SSH_IDENTITY_FILE", "~/.ssh/missing"),
    ] {
        assert!(setup(home, &[], Some(change)).is_err());
    }
    let marker = home.join(".config/dotfiles/profile");
    let lock = crate::transaction::Lock::acquire(home, std::time::Duration::ZERO).unwrap();
    assert!(setup(home, &[], None).is_err());
    drop(lock);
    let pending = marker.with_extension("pending");
    fs::write(&pending, r#"{"from":"devbox personal","to":"base"}"#).unwrap();
    assert!(setup(home, &[], None).is_err());
    fs::remove_file(pending).unwrap();
    fs::write(&marker, "agent").unwrap();
    assert!(setup(home, &[], None).is_err());
    fs::remove_file(marker).unwrap();
    assert!(setup(home, &["--profile", "devbox personal"], None).is_err());
    assert!(!home.join(".gitconfig.local").exists());
    assert!(!home.join(".ssh/github.config").exists());
}

#[test]
#[cfg(target_os = "macos")]
fn managed_git_detects_profile_changes_without_claiming_manual_trust() {
    let dir = fixture();
    let home = dir.path();
    let profile = home.join(".config/dotfiles/profile");
    let git = home.join(".gitconfig.local");
    let user = Principal {
        name: "Example User".into(),
        email: "user@example.com".into(),
    };
    let keys = Keys {
        signing: string(&home.join(".ssh/sign")).unwrap().into(),
        authentication: string(&home.join(".ssh/auth")).unwrap().into(),
    };
    let ready = || {
        git::ready(
            home,
            &user,
            &keys,
            &github_config(&keys.authentication),
            true,
        )
        .unwrap()
    };
    let apply = || git::configure(home, &user, &keys, None).unwrap();
    apply();
    assert!(ready());
    fs::write(&profile, "workstation\n").unwrap();
    assert!(!ready());
    apply();
    assert!(ready());
    assert_eq!(git_value(home, &git, "safe.directory").unwrap(), "");
    fs::write(&profile, "devbox\n").unwrap();
    assert!(!ready());
    run(
        home,
        "git",
        &[
            "config",
            "--file",
            string(&git).unwrap(),
            "safe.directory",
            "/opt/homebrew",
        ],
    )
    .unwrap();
    assert!(ready());
    apply();
    fs::write(&profile, "workstation\n").unwrap();
    assert!(ready());
    apply();
    assert_eq!(
        git_value(home, &git, "safe.directory").unwrap(),
        "/opt/homebrew"
    );
}

#[test]
#[cfg(target_os = "macos")]
fn manual_homebrew_exception_survives_profile_changes() {
    let dir = fixture();
    let home = dir.path();
    let git = home.join(".gitconfig.local");
    fs::write(&git, "[safe]\ndirectory = /opt/homebrew\n").unwrap();
    for role in ["workstation", "devbox", "workstation"] {
        fs::write(home.join(".config/dotfiles/profile"), role).unwrap();
        setup(home, &[], None).unwrap();
        assert_eq!(
            git_value(home, &git, "safe.directory").unwrap(),
            "/opt/homebrew"
        );
    }
}

#[test]
#[cfg(target_os = "macos")]
fn workstation_removes_the_previous_devbox_homebrew_exception() {
    let dir = fixture();
    let home = dir.path();
    let git = home.join(".gitconfig.local");
    setup(home, &[], None).unwrap();
    assert_eq!(
        git_value(home, &git, "safe.directory").unwrap(),
        "/opt/homebrew"
    );
    fs::write(home.join(".config/dotfiles/profile"), "workstation\n").unwrap();
    setup(home, &[], None).unwrap();
    assert!(!fs::read_to_string(git).unwrap().contains("/opt/homebrew"));
}

#[test]
fn conflicts_leave_files_untouched() {
    let dir = fixture();
    let home = dir.path();
    fs::create_dir(home.join(".config/git")).unwrap();
    let auth = home.join(".ssh/auth");
    let public = run(
        home,
        "ssh-keygen",
        &["-y", "-P", "", "-f", string(&auth).unwrap()],
    )
    .unwrap();
    for (name, text) in [
        (".ssh/config.local", "Host=alias GITHUB.com"),
        (".ssh/github.config", "Host elsewhere"),
        (".gitconfig.local", "[alias]\ncustom = status"),
        (".gitconfig.local", "[safe]\ndirectory = /custom"),
        (
            ".gitconfig.local",
            "[safe]\ndirectory = /opt/homebrew\ndirectory = /opt/homebrew",
        ),
        (".config/dotfiles/identity.json", "{}"),
        (".config/dotfiles/identity.toml", ""),
        (".ssh/sign.pub", &public),
    ] {
        let path = home.join(name);
        fs::write(&path, text).unwrap();
        assert!(setup(home, &[], None).is_err(), "{name}");
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        fs::remove_file(path).unwrap();
    }
    let signers = home.join(".config/git/allowed_signers.local");
    symlink(&auth, &signers).unwrap();
    assert!(setup(home, &[], None).is_err());
    assert!(signers.is_symlink());
    fs::remove_file(signers).unwrap();
    fs::set_permissions(auth, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(setup(home, &[], None).is_err());
    assert!(!home.join(".gitconfig.local").exists());
    assert!(!home.join(".ssh/github.config").exists());
}
