#![cfg(feature = "test-chezmoi")]
use dotfiles::Transaction;
use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn render(home: &Path, source: &Path, name: &str, role: &str, personal: bool) -> Vec<u8> {
    let devbox = role == "devbox";
    let workstation = role == "workstation";
    let personal_host = (workstation || devbox) && personal;
    let data = json!({
        "temporarySource": false,
        "profile": {
            "personal": personal, "devbox": devbox, "workstation": workstation, "managed": false,
            "personalHost": personal_host, "tailscale": devbox || personal_host, "agent": false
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

#[cfg(target_os = "macos")]
#[test]
fn rendered_profiles_keep_updater_scope_schedule_and_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap().join("home & space");
    fs::create_dir(&home).unwrap();
    let repo = Path::new("../..").canonicalize().unwrap();
    let source = repo.join("chezmoi");
    let steps = [
        "brew_formula",
        "brew_cask",
        "github_cli_extensions",
        "custom_commands",
    ];
    for role in ["workstation", "devbox"] {
        for personal in [false, true] {
            let cat = |name| render(&home, &source, name, role, personal);
            let plist = tmp.path().join("update.plist");
            fs::write(
                &plist,
                cat("Library/LaunchAgents/local.dotfiles.software-update.plist"),
            )
            .unwrap();
            let parsed = Command::new("/usr/bin/plutil")
                .args(["-convert", "json", "-o", "-"])
                .arg(plist)
                .output()
                .unwrap();
            assert!(parsed.status.success(), "{parsed:?}");
            let job: serde_json::Value = serde_json::from_slice(&parsed.stdout).unwrap();
            assert_eq!(job["Label"], "local.dotfiles.software-update");
            assert_eq!(job["ProcessType"], "Standard");
            assert_eq!(job["Disabled"], true);
            assert_eq!(job["RunAtLoad"], true);
            assert!(job.get("KeepAlive").is_none());
            assert_eq!(
                job["StartCalendarInterval"],
                json!([0, 6, 12, 18].map(|hour| json!({"Hour":hour,"Minute":0})))
            );
            assert_eq!(
                job["ProgramArguments"],
                json!([
                    home.join(".local/share/mise/installs/node/latest/bin/node"),
                    repo.join("maintenance/run.ts"),
                    "software-update",
                    "--",
                    home.join(".local/share/mise/shims/topgrade"),
                    "--config",
                    home.join(".config/topgrade.toml"),
                    "--no-tmux",
                    "--no-ask-retry",
                    "--only",
                    steps[0],
                    steps[1],
                    steps[2],
                    steps[3],
                    "--notify-end",
                    "on_failure",
                    "--yes"
                ])
            );
            let vars: std::collections::BTreeMap<String, String> =
                serde_json::from_value(job["EnvironmentVariables"].clone()).unwrap();
            assert_eq!(vars["HOMEBREW_NO_UPGRADE_QUIT_CASKS"], "1");
            assert!(!vars.contains_key("HOMEBREW_NO_UPGRADE_AUTO_UPDATES_CASKS"));
            assert_eq!(vars["HOMEBREW_NO_INSTALL_CLEANUP"], "1");
            assert_eq!(vars["GIT_TERMINAL_PROMPT"], "0");
            assert!(std::env::split_paths(&vars["PATH"]).any(|p| p == home.join(".local/bin")));
            let config = String::from_utf8(cat(".config/topgrade.toml")).unwrap();
            assert!(!config.contains("no_self_update"));
            let config: toml::Value = toml::from_str(&config).unwrap();
            assert_eq!(
                config["pre_commands"]["Stable Homebrew"].as_str(),
                Some("brew developer off")
            );
            assert_eq!(
                serde_json::to_value(&config["misc"]["only"]).unwrap(),
                json!(steps)
            );
        }
    }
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
    .map(|name| (name, render(&home, &source, name, "base", false)));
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
