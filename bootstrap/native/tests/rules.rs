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
fn rule_sources_stay_inside_their_marketplace() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let plugins = home.join(".claude/plugins");
    fs::create_dir_all(&plugins)?;
    let market = home.join("repo");
    let catalog = market.join(".claude-plugin/marketplace.json");
    fs::create_dir_all(catalog.parent().unwrap())?;
    fs::write(
        plugins.join("known_marketplaces.json"),
        json!({"kit":{"installLocation":market}}).to_string(),
    )?;
    let selected = [Entry {
        item: Plugin {
            name: "sample".into(),
            marketplace: "example/kit".into(),
            marketplace_id: "kit".into(),
        },
        harnesses: vec![Claude],
    }];
    let clients = Clients {
        claude: Some("claude".into()),
        codex: None,
        opencode: false,
        grok: false,
    };
    let sync = |source: &std::path::Path| {
        fs::write(
            &catalog,
            json!({"plugins":[{"name":"sample","source":source}]}).to_string(),
        )?;
        clients.claude_rules(home, &selected)
    };
    let link = home.join(".claude/rules/sample@kit");
    for name in ["", "src/file", "..notes", "..cache/x"] {
        let dir = market.join(name);
        let rules = dir.join("rules");
        fs::create_dir_all(&rules)?;
        fs::write(rules.join("example.md"), "example")?;
        sync(&dir)?;
        assert_eq!(fs::read_link(&link)?, rules);
    }
    let original = fs::read_link(&link)?;
    for dir in [
        home.to_owned(),
        home.join("repo-other/file"),
        market.join("../etc/passwd"),
        home.join("sibling"),
    ] {
        fs::create_dir_all(dir.join("rules"))?;
        assert_eq!(
            sync(&dir).unwrap_err().to_string(),
            "Plugin source escapes marketplace"
        );
        assert_eq!(fs::read_link(&link)?, original);
    }
    let alias = market.join("alias");
    symlink(home.join("sibling"), &alias)?;
    assert_eq!(
        sync(&alias).unwrap_err().to_string(),
        "Linked plugin escapes marketplace"
    );
    assert_eq!(fs::read_link(link)?, original);
    Ok(())
}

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
        grok: false,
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
        grok: false,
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

#[test]
fn claude_links_retire_only_after_all_selected_paths_are_safe() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let market = home.join(".claude/plugins/marketplaces/fixture");
    let source = market.join("rules");
    let rules = home.join(".claude/rules");
    for path in [&source, &rules, &market.join(".claude-plugin")] {
        fs::create_dir_all(path)?;
    }
    fs::write(
        market.join(".claude-plugin/marketplace.json"),
        r#"{"plugins":[{"name":"kit","source":"./"}]}"#,
    )?;
    fs::write(
        home.join(".claude/plugins/known_marketplaces.json"),
        json!({"fixture":{"installLocation":market}}).to_string(),
    )?;
    let text = source.join("comms.md");
    fs::write(&text, "## Comms\n")?;
    let link = rules.join("kit@fixture");
    let old = rules.join("dropped@fixture");
    symlink(&source, &old)?;
    fs::write(rules.join("mine.md"), "## Mine\n")?;
    symlink(&text, rules.join("my-rule.md"))?;
    let selected = [Entry {
        item: Plugin {
            name: "kit".into(),
            marketplace: "example/fixture".into(),
            marketplace_id: "fixture".into(),
        },
        harnesses: vec![Claude],
    }];
    let clients = Clients {
        claude: Some("claude".into()),
        codex: None,
        opencode: false,
        grok: false,
    };
    let sync = || clients.claude_rules(home, &selected);
    fs::create_dir(&link)?;
    assert!(sync().unwrap_err().to_string().contains("not a link"));
    assert_eq!(fs::read_link(&old)?, source);
    fs::remove_dir(&link)?;
    symlink(home, &link)?;
    assert!(sync().unwrap_err().to_string().contains("Unmanaged"));
    assert_eq!(fs::read_link(&link)?, home);
    assert_eq!(fs::read_link(&old)?, source);
    fs::remove_file(&link)?;
    sync()?;
    sync()?;
    assert_eq!(fs::read_dir(&rules)?.count(), 3);
    assert!(!old.is_symlink());
    assert_eq!(fs::read_link(&link)?, source);
    let moved = home.join("missing");
    fs::rename(&market, &moved)?;
    sync()?;
    assert_eq!(fs::read_link(&link)?, source);
    fs::rename(moved, &market)?;
    clients.claude_rules(home, &[])?;
    assert_eq!(fs::read_dir(&rules)?.count(), 2);
    assert_eq!(fs::read_link(rules.join("my-rule.md"))?, text);
    assert_eq!(fs::read_to_string(text)?, "## Comms\n");
    assert_eq!(fs::read_to_string(rules.join("mine.md"))?, "## Mine\n");
    Ok(())
}

#[test]
fn codex_rule_receipts_follow_two_syncs_and_a_profile_switch() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let bin = home.join("bin");
    let codex = home.join(".codex");
    let profile = home.join(".config/dotfiles/profile");
    let rules = codex.join("AGENTS.md");
    let auth = codex.join("auth.json");
    let lock = home.join(".local/state/dotfiles/agents/plugins.lock.json");
    for path in [".config/dotfiles", "agents", "bin", ".codex"] {
        fs::create_dir_all(home.join(path))?;
    }
    fs::write(&auth, "fixture login")?;
    fs::write(&profile, "devbox\n")?;
    let plugins=["extra","kit"].map(|name|json!({"name":name,"marketplace":format!("example/{name}-market"),"harnesses":["codex"]}));
    fs::write(
        home.join("agents/layers.json"),
        json!({"base":{},"devbox":{"plugins":plugins},"workstation":{},"personal":{}}).to_string(),
    )?;
    let cli = bin.join("codex");
    fs::write(
        &cli,
        r#"#!/bin/sh
set -eu
test "$PWD" -ef "$HOME"
case "$*" in
 'plugin list --json') echo '{"installed":[]}' ;;
 'plugin list --marketplace extra-market --json')
    version=1
    if [ -f "$HOME/escape" ]; then version=../../..; fi
    echo '{"installed":[{"name":"extra","marketplaceName":"extra-market","installed":true,"version":"'"$version"'"}]}' ;;
 'plugin list --marketplace kit-market --json')
    if [ -f "$HOME/missing" ]; then echo '{"installed":[]}'
    else echo '{"installed":[{"name":"kit","marketplaceName":"kit-market","installed":true,"version":"1"}]}'; fi ;;
 'plugin marketplace add example/'*|'plugin add '*|'plugin remove '*) ;;
 *) exit 2 ;;
esac
"#,
    )?;
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700))?;
    let sync = |expected| -> io::Result<String> {
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .env("HOME", home)
            .env("PATH", &bin)
            .current_dir(home)
            .args(["agents", "sync"])
            .output()?;
        let message = String::from_utf8_lossy(&result.stderr).into_owned();
        assert_eq!(result.status.code(), Some(expected), "{message}");
        assert_eq!(fs::read_to_string(&auth)?, "fixture login");
        Ok(message)
    };
    let cache = codex.join("plugins/cache");
    for (name, filename, text) in [
        ("kit", "b.md", "## Delivery\n\nShip it.\n"),
        ("kit", "a.md", "\r\n## Comms\r\n"),
        ("extra", "extra.md", "---\n\n## Extra\n"),
    ] {
        let dir = cache.join(format!("{name}-market/{name}/1/rules"));
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(filename), text)?;
    }
    fs::write(home.join("escape"), "")?;
    assert!(sync(1)?.contains("Invalid plugin cache path"));
    assert!(!rules.exists() && !lock.exists());
    fs::remove_file(home.join("escape"))?;
    symlink("../missing/AGENTS.md", &rules)?;
    sync(0)?;
    assert_eq!(
        fs::read_link(&rules)?,
        std::path::Path::new("../missing/AGENTS.md")
    );
    fs::remove_file(&rules)?;
    fs::write(&rules, "unmanaged rules\n")?;
    sync(0)?;
    assert_eq!(fs::read_to_string(&rules)?, "unmanaged rules\n");
    fs::remove_file(&rules)?;
    let expected = "---\n\n## Extra\n\n## Comms\n\n## Delivery\n\nShip it.\n";
    sync(0)?;
    assert_eq!(fs::read_to_string(&rules)?, expected);
    let before = fs::read(&lock)?;
    assert_eq!(fs::metadata(&rules)?.permissions().mode() & 0o777, 0o600);
    fs::set_permissions(&rules, fs::Permissions::from_mode(0o644))?;
    sync(0)?;
    assert_eq!(fs::metadata(&rules)?.permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read(&lock)?, before);
    fs::write(home.join("missing"), "")?;
    assert!(sync(0)?.contains("missing kit@kit-market"));
    assert_eq!(fs::read_to_string(&rules)?, expected);
    fs::remove_file(home.join("missing"))?;
    fs::write(&profile, "base\n")?;
    fs::rename(&cli, home.join("offline"))?;
    sync(0)?;
    assert_eq!(fs::read_to_string(&rules)?, expected);
    assert_eq!(fs::read(&lock)?, before);
    fs::rename(home.join("offline"), &cli)?;
    fs::write(&rules, "local edit\n")?;
    assert!(sync(0)?.contains("Kept modified"));
    assert_eq!(fs::read_to_string(&rules)?, "local edit\n");
    fs::write(&rules, expected)?;
    sync(0)?;
    assert!(!rules.exists());
    Ok(())
}
