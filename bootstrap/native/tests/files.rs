#![cfg(feature = "test-chezmoi")]
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::{env, fs, process::Command};

#[test]
fn files_preview_and_apply_without_managed_runtimes() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let bin = home.join("bin");
    fs::create_dir(&bin).unwrap();
    let find = |name: &str| {
        env::split_paths(&env::var_os("PATH").unwrap())
            .map(|dir| dir.join(name))
            .find(|p| p.is_file())
            .unwrap()
    };
    symlink(find("mise"), bin.join("mise")).unwrap();
    for name in ["launchctl", "systemctl"] {
        let path = bin.join(name);
        fs::write(
            &path,
            "#!/bin/sh\necho \"$0 $*\" >> \"$HOME/service-calls\"\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let root = Path::new("../..").canonicalize().unwrap();
    let template = fs::read_to_string(root.join("chezmoi/.chezmoitemplates/mise.toml")).unwrap();
    let tools: toml::Value = toml::from_str(&template).unwrap();
    let version = tools["tools"]["chezmoi"].as_str().unwrap();
    let cache = home
        .join(".local/share/mise/installs/chezmoi")
        .join(version);
    fs::create_dir_all(&cache).unwrap();
    symlink(find("chezmoi"), cache.join("chezmoi")).unwrap();
    let marker = home.join(".config/dotfiles/profile");
    let pending = marker.with_file_name("profile.pending");
    let profile = home.join(".zprofile");
    fs::write(&profile, "manual").unwrap();
    let invoke_in = |dest: &Path, args: &[&str], success: bool, files: bool| {
        let output = Command::new("/bin/sh")
            .args([
                "-c",
                "umask 000; exec \"$@\"",
                "test",
                env!("CARGO_BIN_EXE_dotfiles"),
            ])
            .current_dir(&root)
            .env_clear()
            .env("HOME", dest)
            .env("MISE_DATA_DIR", home.join(".local/share/mise"))
            .env(
                "PATH",
                env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap(),
            )
            .env("MISE_OFFLINE", "1")
            .env("DOTFILES_TEMPORARY_SOURCE", "1")
            .args(files.then_some("files"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            output.status.success(),
            success,
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        if !files && success {
            let text = String::from_utf8(output.stdout).unwrap();
            assert!(
                text.contains("apply-dotfiles\ninstall-runtimes\nconfigure-codex\nsync-agents")
            );
            assert!(!text.contains("install-repository-dependencies"));
        }
        String::from_utf8(output.stderr).unwrap()
    };
    let invoke = |args: &[&str], success, files| invoke_in(&home, args, success, files);
    let run = |args: &[&str], success| invoke(args, success, true);
    invoke(&["diff", "base"], true, false);
    invoke(&["diff", "base", "--switch-profile"], false, false);
    run(&["diff", "base"], true);
    run(&["diff", "--profile", "base personal"], true);
    run(&["diff", "--profile", "base --personal"], false);
    run(&["apply", "--profile", "base", "--switch-profile"], false);
    invoke(&["diff", "--profile", "base personal"], false, false);
    let lock =
        dotfiles::Transaction::begin(&home, &["plan", "apply", "base"].map(String::from)).unwrap();
    run(&["diff", "base"], false);
    invoke(&["diff"], false, false);
    drop(lock);
    assert!(!marker.exists());
    assert_eq!(fs::read(&profile).unwrap(), b"manual");
    run(&["apply", "base"], true);
    run(&["apply", "--profile", "base"], true);
    assert_eq!(
        fs::metadata(home.join(".zshrc"))
            .unwrap()
            .permissions()
            .mode()
            & 0o022,
        0
    );
    let installed = fs::read(&profile).unwrap();
    assert_ne!(installed, b"manual");
    assert!(!run(&["check"], true).contains("warning:"));
    run(&["verify"], true);
    fs::write(&profile, "edited").unwrap();
    run(&["verify"], false);
    assert!(run(&["check"], true).contains(&format!("warning: {} differs", profile.display())));
    assert_eq!(fs::read(&profile).unwrap(), b"edited");
    fs::write(&profile, "").unwrap();
    assert!(run(&["check"], false).contains(&format!("empty {}", profile.display())));
    fs::remove_file(&profile).unwrap();
    assert!(run(&["check"], false).contains(&format!("missing {}", profile.display())));
    assert!(!profile.exists());
    fs::write(&profile, &installed).unwrap();
    run(&["apply"], true);
    assert_eq!(fs::read(&profile).unwrap(), installed);
    let backups: Vec<_> = fs::read_dir(&home)
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".zprofile.backup.")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(backups[0].path()).unwrap(), b"manual");
    let bad = marker.with_file_name("codex.json");
    symlink("missing", &bad).unwrap();
    run(&["diff"], false);
    run(&["apply"], false);
    assert_eq!(fs::read(&marker).unwrap(), b"base\n");
    fs::remove_file(bad).unwrap();
    run(&["apply", "base", "--personal", "--switch-profile"], false);
    assert!(!pending.exists());
    assert_eq!(fs::read(&marker).unwrap(), b"base\n");
    let devbox = tempfile::tempdir().unwrap();
    invoke_in(devbox.path(), &["apply", "devbox"], true, true);
    for dir in [home.as_path(), devbox.path()] {
        assert!(
            !dir.join("service-calls").exists(),
            "file apply called a service manager"
        );
    }
    #[cfg(target_os = "macos")]
    if !rustix::process::getuid().is_root() {
        let error = invoke_in(devbox.path(), &["apply", "devbox"], false, false);
        assert!(error.contains("launchctl failed"), "{error}");
        let calls = fs::read_to_string(devbox.path().join("service-calls")).unwrap();
        assert!(calls.contains("launchctl disable gui/"));
        assert!(calls.ends_with("/com.apple.photoanalysisd\n"));
    }
}
