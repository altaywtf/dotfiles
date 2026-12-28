use dotfiles::{Selection::*, clients::Clients};
use serde_json::Value;
use std::{fs, io};

#[test]
fn opencode_preserves_service_settings_and_rejects_edits() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let config = home.join(".config/opencode");
    let target = config.join("opencode.jsonc");
    let service = config.join("service.json");
    for path in [
        ".config/dotfiles",
        ".local/bin",
        ".paper/bin",
        ".config/opencode",
    ] {
        fs::create_dir_all(home.join(path))?;
    }
    fs::write(home.join(".paper/bin/paper"), "")?;
    fs::write(home.join(".local/bin/browse"), "")?;
    fs::write(
        home.join(".config/dotfiles/opencode.json"),
        r#"{"claudeConfigDirs":["~/.claude-work","~/.claude"]}"#,
    )?;
    fs::write(&service, r#"{"env":{"OTHER":"keep"},"port":4321}"#)?;
    let clients = Clients {
        claude: None,
        codex: None,
        opencode: true,
    };
    let run = |profile, check| clients.opencode_config(home, &config, profile, &[], check);
    assert!(run(WorkstationPersonal, true).is_err());
    assert!(!target.exists());
    run(WorkstationPersonal, false)?;
    let original = fs::read_to_string(&target)?;
    let doc: Value = serde_json::from_str(original.split_once('\n').unwrap().1)?;
    assert_eq!(
        doc["providers"]["claude-agent"]["settings"]["configDir"][0],
        "~/.claude-work"
    );
    assert_eq!(doc["mcp"]["servers"]["browse"]["pool"], true);
    assert_eq!(doc["mcp"]["servers"]["paper"]["type"], "local");
    run(WorkstationPersonal, true)?;
    assert!(run(Devbox, true).is_err());
    assert_eq!(fs::read_to_string(&target)?, original);
    run(Devbox, false)?;
    let doc: Value = serde_json::from_slice(&fs::read(&service)?)?;
    assert_eq!(doc["port"], 4321);
    assert_eq!(doc["env"]["OTHER"], "keep");
    assert!(doc["env"]["OPENCODE_CLAUDE_PATH"].is_string());
    let text = fs::read_to_string(&target)?;
    assert!(!text.contains("paper") && !text.contains("browse") && !text.contains("providers"));
    run(WorkstationPersonal, false)?;
    let settings: Value = serde_json::from_slice(&fs::read(&service)?)?;
    assert!(settings["env"].get("OPENCODE_CLAUDE_PATH").is_none());
    fs::write(&service, serde_json::to_vec(&doc)?)?;
    assert!(run(WorkstationPersonal, true).is_err());
    let mut custom = doc;
    custom["env"]["OPENCODE_CLAUDE_PATH"] = "/custom/claude".into();
    fs::write(&service, serde_json::to_vec(&custom)?)?;
    run(WorkstationPersonal, true)?;
    use std::os::unix::ffi::OsStrExt;
    let invalid = home.join(std::ffi::OsStr::from_bytes(&[0xff]));
    assert!(
        clients
            .opencode_config(&invalid, &config, Devbox, &[], false)
            .is_err()
    );
    let edited = format!("{text} // local");
    fs::write(&target, &edited)?;
    assert!(run(Workstation, false).is_err());
    assert_eq!(fs::read_to_string(target)?, edited);
    Ok(())
}
