use dotfiles::Transaction;
use serde_json::json;
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::{fs, path::Path};

fn setup() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join(".config/dotfiles");
    for dir in [&config, &home.path().join(".claude")] {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .unwrap();
    }
    fs::write(config.join("profile"), "devbox personal\n").unwrap();
    fs::write(
        config.join("gatewai.json"),
        r#"{"keyCommand":"fixture","baseUrl":"https://example.test/v1"}"#,
    )
    .unwrap();
    fs::write(home.path().join(".claude/settings.json"),r#"{"apiKeyHelper":"fixture","env":{"ANTHROPIC_BASE_URL":"https://example.test","ENABLE_CLAUDEAI_MCP_SERVERS":"false","KEEP":"yes"}}"#).unwrap();
    home
}

fn switch(home: &Path) -> Transaction {
    Transaction::begin(
        home,
        &["plan", "apply", "base", "--switch-profile"].map(String::from),
    )
    .unwrap()
}

#[test]
fn cleanup_resumes_and_preserves_local_preferences() {
    let source = Path::new("../../chezmoi");
    for keep in [false, true] {
        let h = setup();
        let home = h.path();
        let settings = home.join(".claude/settings.json");
        let original = fs::read(&settings).unwrap();
        if keep {
            fs::write(
                home.join(".config/dotfiles/claude-settings.json"),
                r#"{"env":{"ENABLE_CLAUDEAI_MCP_SERVERS":false,"ANTHROPIC_BASE_URL":"custom"}}"#,
            )
            .unwrap();
        }
        switch(home).cleanup_personal(source).unwrap();
        let updated = fs::read(&settings).unwrap();
        if keep {
            assert_eq!(original, updated);
        } else {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&updated).unwrap(),
                json!({"env":{"KEEP":"yes"}})
            );
        }
        let mut tx = switch(home);
        tx.cleanup_personal(source).unwrap();
        assert_eq!(fs::read(settings).unwrap(), updated);
        tx.publish().unwrap();
        tx.finish().unwrap();
    }
}

#[test]
fn changing_gateway_credentials_preserves_the_old_settings_and_the_new_source() {
    let h = setup();
    let home = h.path();
    let config = home.join(".config/dotfiles/gatewai.json");
    let changed = r#"{"keyCommand":"changed","baseUrl":"https://example.test/v1"}"#;
    fs::write(&config, changed).unwrap();
    switch(home)
        .cleanup_personal(Path::new("../../chezmoi"))
        .unwrap();
    assert_eq!(fs::read_to_string(config).unwrap(), changed);
    let settings = fs::read(home.join(".claude/settings.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&settings).unwrap(),
        json!({
            "apiKeyHelper":"fixture","env":{"ANTHROPIC_BASE_URL":"https://example.test","KEEP":"yes"}
        })
    );
}

#[test]
fn unsafe_or_invalid_settings_keep_switch_pending() {
    let h = setup();
    let home = h.path();
    let settings = home.join(".claude/settings.json");
    let saved = home.join("saved");
    fs::rename(&settings, &saved).unwrap();
    symlink(&saved, &settings).unwrap();
    let source = Path::new("../../chezmoi");
    assert!(switch(home).cleanup_personal(source).is_err());
    assert!(settings.is_symlink());
    fs::remove_file(&settings).unwrap();
    fs::write(&settings, b"{").unwrap();
    assert!(switch(home).cleanup_personal(source).is_err());
    assert_eq!(fs::read(settings).unwrap(), b"{");
    assert!(home.join(".config/dotfiles/profile.pending").exists());
}

#[cfg(all(target_os = "macos", feature = "test-chezmoi"))]
#[test]
fn removes_only_the_exact_prior_plist() {
    let h = setup();
    let home = h.path();
    let source = Path::new("../../chezmoi").canonicalize().unwrap();
    let plist = home.join("Library/LaunchAgents/local.dotfiles.opencode.plist");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(plist.parent().unwrap())
        .unwrap();
    let result = std::process::Command::new("chezmoi").env("HOME",home)
        .arg("--source").arg(&source).arg("--destination").arg(home)
        .args(["--override-data",r#"{"profile":{"agent":false,"personalHost":true,"devbox":true,"workstation":false,"managed":false,"personal":true,"tailscale":true}}"#,"cat"]).arg(&plist).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    fs::write(&plist, "edited").unwrap();
    let tx = switch(home);
    tx.cleanup_personal(&source).unwrap();
    assert_eq!(fs::read(&plist).unwrap(), b"edited");
    fs::write(&plist, result.stdout).unwrap();
    tx.cleanup_personal(&source).unwrap();
    assert!(!plist.exists());
}
