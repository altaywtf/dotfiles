#![cfg(feature = "test-chezmoi")]
use dotfiles::Transaction;
use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn render(home: &Path, source: &Path, name: &str) -> Vec<u8> {
    let data = json!({
        "temporarySource": false,
        "profile": {
            "personal": false, "devbox": false, "workstation": false, "managed": false,
            "personalHost": false, "tailscale": false, "agent": false
        }
    });
    let result = Command::new("chezmoi")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home)
        .arg("--source")
        .arg(source)
        .arg("--destination")
        .arg(home)
        .arg("--override-data")
        .arg(data.to_string())
        .arg("cat")
        .arg(home.join(name))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!result.stdout.is_empty(), "{name}");
    result.stdout
}

#[test]
fn base_matches_chezmoi_before_and_after_restoring_local_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let source = Path::new("../../chezmoi").canonicalize().unwrap();
    let mut tx = Transaction::begin(&home, &["plan", "apply", "base"].map(String::from)).unwrap();
    tx.select_initial().unwrap();
    let block = "# >>> example (managed) >>>\nexport EXAMPLE=1\n# <<< example (managed) <<<\n";
    for name in [".zshrc", ".zshenv"] {
        fs::write(home.join(name), format!("old\n{block}")).unwrap();
    }
    let claude = home.join(".claude");
    fs::create_dir(&claude).unwrap();
    let settings = claude.join("settings.json");
    let original = br#"{"attribution":{"commit":"","pr":""},"env":{"KEEP":"yes"}}"#;
    fs::write(&settings, original).unwrap();
    let local = home.join(".config/dotfiles/claude-settings.json");
    fs::write(&local, br#"{"model":"local","env":{"LOCAL":"1"}}"#).unwrap();
    fs::set_permissions(&local, fs::Permissions::from_mode(0o600)).unwrap();
    let ssh = home.join(".ssh");
    fs::create_dir(&ssh).unwrap();
    fs::write(ssh.join("config"), "old\n").unwrap();
    fs::set_permissions(ssh.join("config"), fs::Permissions::from_mode(0o644)).unwrap();
    let expected = [
        ".zshrc",
        ".zshenv",
        ".claude/settings.json",
        ".config/mise/config.toml",
        ".ssh/config",
        #[cfg(target_os = "macos")]
        "Library/LaunchAgents/local.dotfiles.software-update.plist",
        #[cfg(target_os = "linux")]
        ".config/systemd/user/dotfiles-software-update.service",
        #[cfg(target_os = "linux")]
        ".config/systemd/user/dotfiles-software-update.timer",
    ]
    .map(|name| (name, render(&home, &source, name)));
    let apply = || {
        tx.apply_managed(&source, false).unwrap();
        for (name, bytes) in &expected {
            assert_eq!(&fs::read(home.join(name)).unwrap(), bytes, "{name}");
        }
        for (path, mode) in [
            (&ssh, 0o700),
            (&ssh.join("config"), 0o600),
            (&settings, 0o600),
        ] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                mode,
                "{path:?}"
            );
        }
        let saved: Vec<_> = fs::read_dir(&claude)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("settings.json.backup.")
            })
            .collect();
        assert_eq!(saved.len(), 1);
        assert_eq!(fs::read(&saved[0]).unwrap(), original);
        saved
    };
    let saved = apply();
    for name in [".zshrc", ".zshenv"] {
        let text = fs::read_to_string(home.join(name)).unwrap();
        assert_eq!(text.matches(block).count(), 1, "{name}");
    }
    let merged: serde_json::Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    assert_eq!(merged["model"], "local");
    assert_eq!(merged["env"]["LOCAL"], "1");
    assert_eq!(merged["env"]["KEEP"], "yes");
    assert_eq!(merged["attribution"], json!({"sessionUrl": false}));
    assert_eq!(apply(), saved);
    fs::rename(&saved[0], &settings).unwrap();
    let restored = apply();
    let rc = home.join(".zshrc");
    let broken = block.replace("<<< example", "<<< other");
    fs::write(&rc, &broken).unwrap();
    assert!(tx.apply_managed(&source, false).is_err());
    assert_eq!(fs::read_to_string(rc).unwrap(), broken);
    assert_eq!(fs::read(&restored[0]).unwrap(), original);
}
