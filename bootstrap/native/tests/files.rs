#![cfg(feature = "test-chezmoi")]
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::{env, fs, process::Command};

fn chezmoi_version() -> String {
    let pins: toml::Value =
        toml::from_str(include_str!("../../../chezmoi/.chezmoitemplates/mise.toml")).unwrap();
    pins["tools"]["chezmoi"].as_str().unwrap().to_owned()
}

#[test]
fn files_provisions_the_pin_even_with_a_stale_shim() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let bin = home.join("bin");
    fs::create_dir(&bin).unwrap();
    let stub = |name: &str, script: &str| {
        let path = bin.join(name);
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    stub(
        "mise",
        r#"
echo "$*" >> "$HOME/calls"
if [ "$2" = install ]; then echo "fixture download failed" >&2; fi
exit 1"#,
    );
    let version = chezmoi_version();
    let calls = home.join("calls");
    for stale in [false, true] {
        if stale {
            stub("chezmoi", r#"echo "stale shim" >> "$HOME/calls"; exit 1"#);
        }
        let output = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .current_dir("../..")
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &bin)
            .env("DOTFILES_TEMPORARY_SOURCE", "1")
            .args(["files", "apply", "--profile", "base"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains("fixture download failed"), "{stderr}");
        assert!(
            stderr.contains(&format!("cannot install chezmoi@{version}")),
            "{stderr}"
        );
        assert_eq!(
            fs::read_to_string(&calls).unwrap(),
            format!(
                "--no-config which chezmoi --tool chezmoi@{version}\n--no-config install chezmoi@{version}\n"
            )
        );
        fs::remove_file(&calls).unwrap();
        assert!(!home.join(".config/dotfiles/profile").exists());
    }
}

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
    let cache = home
        .join(".local/share/mise/installs/chezmoi")
        .join(chezmoi_version());
    fs::create_dir_all(&cache).unwrap();
    let renderer = cache.join("chezmoi");
    fs::write(
        &renderer,
        r#"#!/bin/sh
for arg; do
    if [ "$arg" = apply ]; then umask >> "$HOME/umasks"; fi
done
exec "$RENDERER" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&renderer, fs::Permissions::from_mode(0o755)).unwrap();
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
            .env("RENDERER", find("chezmoi"))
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
            if cfg!(target_os = "macos") && args.contains(&"devbox") {
                assert!(text.contains("apply-dotfiles\ndisable-photo-analysis\ninstall-runtimes"));
            } else {
                assert!(
                    text.contains("apply-dotfiles\ninstall-runtimes\nconfigure-codex\nsync-agents")
                );
            }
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
    let masks = fs::read_to_string(home.join("umasks")).unwrap();
    assert!(masks.lines().count() >= 2);
    assert!(masks.lines().all(|mask| mask == "0022"), "{masks}");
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
    // The full apply uses /bin/launchctl in the real GUI domain regardless of HOME.
    // Exercise its failure path with injected actions in transaction::install.
    invoke_in(devbox.path(), &["diff", "devbox"], true, false);
    for dir in [home.as_path(), devbox.path()] {
        assert!(
            !dir.join("service-calls").exists(),
            "file apply called a service manager"
        );
    }
}
