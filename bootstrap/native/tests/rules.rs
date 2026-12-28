use dotfiles::{
    catalog::Plugin,
    clients::Clients,
    ownership::{Entry, Harness::*},
};
use serde_json::json;
use std::{
    fs, io,
    os::unix::fs::{PermissionsExt, symlink},
};

#[test]
fn preserve_edited_rules_and_unmanaged_links() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let codex = home.join(".codex");
    let cli = home.join("codex");
    fs::write(
        &cli,
        r#"#!/bin/sh
test ./codex -ef "$0" || exit 1
echo '{"installed":[{"name":"sample","version":"1","marketplaceName":"kit","installed":true}]}'
"#,
    )?;
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700))?;
    let clients = Clients {
        claude: Some("claude".into()),
        codex: Some(cli),
        opencode: false,
    };
    let selected = [Entry {
        item: Plugin {
            name: "sample".into(),
            marketplace: "example/kit".into(),
            marketplace_id: "kit".into(),
        },
        harnesses: vec![Claude, Codex],
    }];
    let dir = codex.join("plugins/cache/kit/sample/1/rules");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("b.md"), " b\r\n")?;
    fs::write(dir.join("a.md"), "a\r")?;
    let target = codex.join("AGENTS.md");
    clients.codex_rules(home, &codex, &selected)?;
    assert_eq!(fs::read_to_string(&target)?, "a\n\nb\n");
    let mut missing = selected.clone();
    missing[0].item.name = "removed".into();
    missing[0].harnesses = vec![Codex];
    let message = clients
        .check_rules(home, &codex, &missing)
        .unwrap_err()
        .to_string();
    assert!(message.contains("checkout that declares it"));
    assert_eq!(fs::read_to_string(&target)?, "a\n\nb\n");
    fs::write(&target, "local")?;
    let receipt = fs::read_dir(home.join(".local/state/dotfiles/agents/rules"))?
        .next()
        .unwrap()?
        .path();
    let hash = fs::read(&receipt)?;
    fs::write(&receipt, [0xff])?;
    clients.codex_rules(home, &codex, &selected)?;
    assert_eq!(fs::read_to_string(&target)?, "local");
    fs::write(&receipt, hash)?;
    clients.codex_rules(home, &codex, &selected)?;
    clients.codex_rules(home, &codex, &[])?;
    assert_eq!(fs::read_to_string(&target)?, "local");
    fs::write(&target, "a\n\nb\n")?;
    clients.codex_rules(home, &codex, &[])?;
    assert!(!target.exists());

    let market = home.join(".claude/plugins/marketplaces/kit");
    fs::create_dir_all(market.join(".claude-plugin"))?;
    fs::write(
        home.join(".claude/plugins/known_marketplaces.json"),
        json!({"kit":{"installLocation":market}}).to_string(),
    )?;
    let catalog = market.join(".claude-plugin/marketplace.json");
    fs::write(
        &catalog,
        r#"{"plugins":[{"name":"sample","source":"./sample"}]}"#,
    )?;
    let source = market.join("sample/rules");
    fs::create_dir_all(&source)?;
    fs::write(source.join("a.md"), "a")?;
    let link = home.join(".claude/rules/sample@kit");
    clients.claude_rules(home, &selected)?;
    assert_eq!(fs::read_link(&link)?, source);
    assert!(clients.check_rules(home, &codex, &selected).is_err());
    assert!(!target.exists());
    clients.codex_rules(home, &codex, &selected)?;
    clients.check_rules(home, &codex, &selected)?;
    fs::write(dir.join("new.md"), "new rule")?;
    assert!(clients.check_rules(home, &codex, &selected).is_err());
    assert_eq!(fs::read_to_string(&target)?, "a\n\nb\n");
    fs::remove_file(dir.join("new.md"))?;
    fs::write(&target, "")?;
    assert!(clients.check_rules(home, &codex, &selected).is_err());
    fs::write(&target, "local")?;
    clients.check_rules(home, &codex, &selected)?;
    assert_eq!(fs::read_to_string(&target)?, "local");
    fs::remove_file(&link)?;
    assert!(clients.check_rules(home, &codex, &selected).is_err());
    assert!(!link.is_symlink());
    let absent = Clients {
        claude: None,
        codex: clients.codex.clone(),
        opencode: false,
    };
    absent.check_rules(home, &codex, &selected)?;
    fs::write(&link, "foreign")?;
    assert!(clients.check_rules(home, &codex, &selected).is_err());
    assert_eq!(fs::read_to_string(&link)?, "foreign");
    fs::remove_file(&link)?;
    clients.claude_rules(home, &selected)?;
    fs::remove_file(&catalog)?;
    clients.claude_rules(home, &selected)?;
    assert!(link.is_symlink());
    clients.claude_rules(home, &[])?;
    assert!(!link.is_symlink());
    symlink(&dir, &link)?;
    fs::write(
        &catalog,
        r#"{"plugins":[{"name":"sample","source":"./sample"}]}"#,
    )?;
    assert!(clients.claude_rules(home, &selected).is_err());
    assert_eq!(fs::read_link(link)?, dir);
    Ok(())
}
