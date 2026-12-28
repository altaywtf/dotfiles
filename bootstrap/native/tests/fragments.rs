use dotfiles::Transaction;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn begin(home: &Path, args: &[&str]) -> Transaction {
    Transaction::begin(
        home,
        &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
    )
    .unwrap()
}

#[test]
fn repair_invalid_settings_and_resume_on_either_side_of_source_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let config = home.join(".config/dotfiles");
    fs::create_dir_all(&config).unwrap();
    let setting = config.join("agent-source");
    let link = config.join("codex.json");
    for name in ["old", "new"] {
        let dir = home.join(name).join("settings");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("codex.json"), "{}").unwrap();
    }
    let apply = ["plan", "apply"];
    for value in ["", "relative"] {
        fs::write(&setting, value).unwrap();
        assert!(begin(home, &apply).prepare_fragments().is_err());
        begin(home, &["plan", "apply", "--agent-source", "~/old"])
            .prepare_fragments()
            .unwrap();
    }
    for name in ["old", "new"] {
        fs::remove_file(&link).unwrap();
        let selected = home.join(name);
        fs::write(&setting, format!("{}\n", selected.display())).unwrap();
        begin(home, &apply).prepare_fragments().unwrap();
        assert_eq!(
            fs::read_link(&link).unwrap(),
            selected.join("settings/codex.json")
        );
    }
    begin(home, &["plan", "apply", "--agent-source", "~/old"])
        .prepare_fragments()
        .unwrap();
    assert_eq!(
        fs::read_link(&link).unwrap(),
        home.join("old/settings/codex.json")
    );
}

#[test]
fn preserve_unrelated_links_and_reject_shared_files() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let config = home.join(".config/dotfiles");
    let source = home.join("external/settings");
    fs::create_dir_all(&source).unwrap();
    let args = ["plan", "apply", "base", "--agent-source", "~/external"];
    let original = home.join("private");
    fs::write(&original, "{}").unwrap();
    fs::set_permissions(&original, fs::Permissions::from_mode(0o644)).unwrap();
    let fragment = source.join("codex.json");
    fs::hard_link(&original, &fragment).unwrap();
    assert!(begin(home, &args).prepare_fragments().is_err());
    assert_eq!(
        fs::metadata(&original).unwrap().permissions().mode() & 0o777,
        0o644
    );
    assert!(!config.exists());
    fs::remove_file(&fragment).unwrap();
    fs::create_dir_all(&config).unwrap();
    let local = config.join("codex.json");
    symlink(&original, &local).unwrap();
    begin(home, &args).prepare_fragments().unwrap();
    assert_eq!(fs::read_link(&local).unwrap(), original);
    fs::write(&fragment, "{}").unwrap();
    assert!(begin(home, &args).prepare_fragments().is_err());
    assert_eq!(fs::read_link(&local).unwrap(), original);
    fs::remove_file(&local).unwrap();
    begin(home, &args).prepare_fragments().unwrap();
    fs::remove_file(&fragment).unwrap();
    symlink("missing", &fragment).unwrap();
    begin(home, &args).prepare_fragments().unwrap();
    assert!(!local.is_symlink());
}

#[test]
fn source_validation_precedes_reservation_and_links_preserve_overrides() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let config = home.join(".config/dotfiles");
    let args = [
        "plan",
        "apply",
        "devbox",
        "--personal",
        "--agent-source",
        "~/external",
    ];
    assert!(begin(home, &args).prepare_fragments().is_err());
    assert!(!config.exists());
    let root = home.join("external/settings");
    fs::create_dir_all(&root).unwrap();
    let fragment = root.join("claude-settings.json");
    let link = config.join("claude-settings.json");
    fs::write(
        &fragment,
        r#"{"env":{"ENABLE_CLAUDEAI_MCP_SERVERS":"false"}}"#,
    )
    .unwrap();
    fs::set_permissions(&fragment, fs::Permissions::from_mode(0o666)).unwrap();
    assert!(begin(home, &args).prepare_fragments().is_err());
    assert!(!config.exists());
    fs::set_permissions(&fragment, fs::Permissions::from_mode(0o644)).unwrap();
    let mut tx = begin(home, &args);
    tx.prepare_fragments().unwrap();
    tx.finish().unwrap();
    assert_eq!(fs::read_link(&link).unwrap(), fragment);
    assert_eq!(
        fs::metadata(&fragment).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let claude = home.join(".claude");
    fs::create_dir(&claude).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let settings = claude.join("settings.json");
    fs::copy(&fragment, &settings).unwrap();
    let mut tx = begin(home, &["plan", "apply", "base", "--switch-profile"]);
    tx.prepare_fragments().unwrap();
    tx.cleanup_personal(Path::new("../../chezmoi")).unwrap();
    assert_eq!(fs::read(&fragment).unwrap(), fs::read(&settings).unwrap());
    tx.publish().unwrap();
    tx.finish().unwrap();
    fs::remove_file(&fragment).unwrap();
    begin(home, &["plan", "apply"]).prepare_fragments().unwrap();
    assert!(!link.is_symlink());
    fs::write(&link, "local").unwrap();
    fs::write(fragment, "{}").unwrap();
    assert!(begin(home, &["plan", "apply"]).prepare_fragments().is_err());
    assert_eq!(fs::read(link).unwrap(), b"local");
}
