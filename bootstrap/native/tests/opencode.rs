use dotfiles::{
    Selection::*,
    clients::{Clients, PluginMode},
};
use serde_json::Value;
use std::{fs, io};

fn mode(check: bool) -> PluginMode {
    if check {
        PluginMode::Check
    } else {
        PluginMode::Sync
    }
}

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
        grok: false,
    };
    let run = |profile, check| clients.opencode_config(home, &config, profile, &[], mode(check));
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
            .opencode_config(&invalid, &config, Devbox, &[], PluginMode::Sync)
            .is_err()
    );
    let edited = format!("{text} // local");
    fs::write(&target, &edited)?;
    assert!(run(Workstation, false).is_err());
    assert_eq!(fs::read_to_string(target)?, edited);
    Ok(())
}

fn client() -> Clients {
    Clients {
        claude: None,
        codex: None,
        opencode: true,
        grok: false,
    }
}

#[test]
fn plugin_and_server_selection_survives_failed_refresh_and_profile_changes() -> io::Result<()> {
    use dotfiles::{
        catalog::Plugin,
        ownership::{Entry, Harness::*},
    };
    use serde_json::json;
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let root = home.join("fixture");
    let config = home.join(".config/opencode");
    let file = config.join("opencode.jsonc");
    for path in [".claude-plugin", "skills/demo", "rules"] {
        fs::create_dir_all(root.join(path))?;
    }
    fs::write(
        root.join(".claude-plugin/marketplace.json"),
        r#"{"plugins":[{"name":"kit","source":"./"}]}"#,
    )?;
    fs::write(root.join("rules/z.md"), "Last")?;
    fs::write(root.join("rules/a.md"), "---\n\nFirst\n\n---\n\nSecond")?;
    let manifest = root.join(".mcp.json");
    let valid = r#"{"mcpServers":{"remote":{"type":"http","url":"https://example.org/mcp"}}}"#;
    fs::write(&manifest, valid)?;
    let browse = home.join(".local/bin/browse");
    let paper = home.join(".paper/bin/paper");
    for path in [&browse, &paper] {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, "")?;
    }
    let run = |profile, active, check| {
        let plugin = Entry {
            item: Plugin {
                name: "kit".into(),
                marketplace: root.to_str().unwrap().into(),
                marketplace_id: "fixture".into(),
            },
            harnesses: if active {
                vec![Claude, Opencode]
            } else {
                vec![Claude]
            },
        };
        client().opencode_config(home, &config, profile, &[plugin], mode(check))
    };
    for (profile, has_paper, has_browse) in [
        (WorkstationPersonal, true, true),
        (DevboxPersonal, true, false),
        (Workstation, false, true),
        (WorkstationPersonal, true, true),
    ] {
        run(profile, true, false)?;
        let original = fs::read_to_string(&file)?;
        let doc: Value = serde_json::from_str(original.split_once('\n').unwrap().1)?;
        assert_eq!(doc["instructions"], json!([root.join("rules/*.md")]));
        assert_eq!(doc["skills"], json!([root.join("skills")]));
        let servers = &doc["mcp"]["servers"];
        assert_eq!(
            servers["remote"],
            json!({"type":"remote","url":"https://example.org/mcp"})
        );
        assert_eq!(
            servers["paper"],
            if has_paper {
                json!({"type":"local","command":[paper,"mcp"]})
            } else {
                Value::Null
            }
        );
        assert_eq!(
            servers["browse"]["command"],
            if has_browse {
                json!([browse, "mcp"])
            } else {
                Value::Null
            }
        );
        run(profile, true, false)?;
        assert_eq!(fs::read_to_string(&file)?, original);
    }
    let original = fs::read(&file)?;
    assert!(
        run(Devbox, false, true)
            .unwrap_err()
            .to_string()
            .contains("drift")
    );
    assert_eq!(fs::read(&file)?, original);
    fs::write(&manifest, "{")?;
    assert!(run(Devbox, true, false).is_err());
    assert_eq!(fs::read(&file)?, original);
    run(Devbox, false, false)?;
    let text = fs::read_to_string(&file)?;
    for key in ["paper", "browse", "example.org", "fixture"] {
        assert!(!text.contains(key));
    }
    fs::write(&file, "{}")?;
    assert!(
        run(Devbox, false, false)
            .unwrap_err()
            .to_string()
            .contains("unmanaged")
    );
    assert_eq!(fs::read_to_string(&file)?, "{}");
    Ok(())
}

#[test]
fn account_order_uses_only_safe_personal_fragments() -> io::Result<()> {
    use serde_json::json;
    use std::os::unix::fs::{PermissionsExt, symlink};
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let config = home.join(".config/opencode");
    let file = config.join("opencode.jsonc");
    let local = home.join(".config/dotfiles");
    fs::create_dir_all(&local)?;
    let run = |profile| -> io::Result<Value> {
        client().opencode_config(home, &config, profile, &[], PluginMode::Sync)?;
        client().opencode_config(home, &config, profile, &[], PluginMode::Check)?;
        let text = fs::read_to_string(&file)?;
        Ok(serde_json::from_str(text.split_once('\n').unwrap().1)?)
    };
    assert!(run(WorkstationPersonal)?.get("providers").is_none());
    let path = home.join("private.json");
    symlink(&path, local.join("opencode.json"))?;
    let dirs = json!(["~/.claude", "~/.claude-other"]);
    fs::write(&path, json!({"claudeConfigDirs":dirs}).to_string())?;
    for profile in [WorkstationPersonal, DevboxPersonal] {
        assert_eq!(
            run(profile)?["providers"],
            json!({"claude-agent":{"settings":{"configDir":dirs}}})
        );
    }
    assert!(run(Devbox)?.get("providers").is_none());
    let original = fs::read(&file)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o620))?;
    assert!(
        run(DevboxPersonal)
            .unwrap_err()
            .to_string()
            .contains("unsafe path")
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    fs::write(&path, r#"{"claudeConfigDirs":[]}"#)?;
    assert!(
        run(DevboxPersonal)
            .unwrap_err()
            .to_string()
            .contains("claudeConfigDirs")
    );
    assert_eq!(fs::read(&file)?, original);
    Ok(())
}

#[test]
fn personal_subagent_model_is_optional_and_validated() -> io::Result<()> {
    use serde_json::json;
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let config = home.join(".config/opencode");
    let file = config.join("opencode.jsonc");
    let local = home.join(".config/dotfiles/opencode.json");
    fs::create_dir_all(local.parent().unwrap())?;
    let run = |profile, model: Value| -> io::Result<Value> {
        let mut doc = json!({"claudeConfigDirs":["~/.claude"]});
        if !model.is_null() {
            doc["subagentModel"] = model;
        }
        fs::write(&local, doc.to_string())?;
        client().opencode_config(home, &config, profile, &[], PluginMode::Sync)?;
        client().opencode_config(home, &config, profile, &[], PluginMode::Check)?;
        let text = fs::read_to_string(&file)?;
        Ok(serde_json::from_str(text.split_once('\n').unwrap().1)?)
    };
    assert!(
        run(WorkstationPersonal, Value::Null)?
            .get("agents")
            .is_none()
    );
    for model in ["example/small", "example/small#high", "router/lab/small"] {
        assert_eq!(
            run(DevboxPersonal, json!(model))?["agents"],
            json!({"general":{"model":model},"explore":{"model":model}})
        );
    }
    assert!(run(Devbox, json!("example/small"))?.get("agents").is_none());
    let original = fs::read(&file)?;
    for model in [
        json!(""),
        json!("small"),
        json!("/small"),
        json!("example/"),
        json!("example/#high"),
        json!("example/small#"),
        json!("example/small#a#b"),
        json!("example/sm all"),
        json!(1),
    ] {
        let error = run(DevboxPersonal, model.clone()).unwrap_err().to_string();
        assert!(error.contains("subagentModel"), "{model}: {error}");
        assert_eq!(fs::read(&file)?, original);
    }
    Ok(())
}

#[test]
fn service_drift_is_read_only_until_sync_and_invalid_env_is_preserved() -> io::Result<()> {
    use serde_json::json;
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let config = home.join("config/opencode");
    let service = config.join("service.json");
    let run = |profile, check| client().opencode_config(home, &config, profile, &[], mode(check));
    let managed = json!({"OPENCODE_DISABLE_CLAUDE_CODE_SKILLS":"1","OPENCODE_DISABLE_CLAUDE_CODE_PROMPT":"1","OPENCODE_CLAUDE_PATH":home.join(".local/share/mise/shims/claude")});
    let read = || -> io::Result<Value> { Ok(serde_json::from_slice(&fs::read(&service)?)?) };
    run(DevboxPersonal, false)?;
    assert_eq!(read()?, json!({"env":managed}));
    for (before, after) in [
        (
            json!({"port":43210,"remote":false,"env":{"OTHER":"keep","OPENCODE_DISABLE_CLAUDE_CODE_SKILLS":"0"}}),
            json!({"port":43210,"remote":false,"env":managed}),
        ),
        (
            json!({"env":{"OPENCODE_DISABLE_CLAUDE_CODE_SKILLS":"1","OPENCODE_CLAUDE_PATH":"/installs/claude-code/old/claude"}}),
            json!({"env":managed}),
        ),
    ] {
        fs::write(&service, before.to_string())?;
        assert!(
            run(DevboxPersonal, true)
                .unwrap_err()
                .to_string()
                .contains("drift")
        );
        assert_eq!(fs::read_to_string(&service)?, before.to_string());
        run(DevboxPersonal, false)?;
        let mut expected = after;
        if before.get("port").is_some() {
            expected["env"]["OTHER"] = json!("keep");
        }
        assert_eq!(read()?, expected);
        run(DevboxPersonal, true)?;
    }
    let workstation = json!({"env":{"OPENCODE_DISABLE_CLAUDE_CODE_SKILLS":"1","OPENCODE_DISABLE_CLAUDE_CODE_PROMPT":"1","OTHER":"keep"}});
    fs::write(&service, workstation.to_string())?;
    run(WorkstationPersonal, true)?;
    run(WorkstationPersonal, false)?;
    assert_eq!(read()?, workstation);
    let invalid = r#"{"env":"private-value"}"#;
    fs::write(&service, invalid)?;
    let error = run(DevboxPersonal, false).unwrap_err().to_string();
    assert!(error.contains("Invalid OpenCode service") && !error.contains("private-value"));
    assert_eq!(fs::read_to_string(service)?, invalid);
    Ok(())
}
