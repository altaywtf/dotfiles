use dotfiles::{
    catalog::{Category, Overlay, Plugin},
    clients::Clients,
    ownership::{Entry, Harness::*},
};
use serde_json::Value;
use std::{
    fs,
    io::{self, Error},
    os::unix::fs::PermissionsExt,
};

#[test]
fn clients_share_marketplaces_and_recover_confirmed_installs() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let client = |name: &str| -> io::Result<_> {
        let path = dir.join(name);
        fs::write(
            &path,
            r#"#!/bin/sh
set -eu
cd "${0%/*}"
echo "${0##*/} $*" >> calls
case "${0##*/} $*" in
  'claude plugin list --json') echo '[{"id":"existing@kit"}]' ;;
  'codex plugin list --json') echo '{"installed":[{"name":"existing","marketplaceName":"kit"}]}' ;;
  'claude plugin uninstall -y fresh@kit') echo 'not found in installed plugins' >&2; exit 1 ;;
esac
"#,
        )?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        Ok(path)
    };
    let clients = Clients {
        claude: Some(client("claude")?),
        codex: Some(client("codex")?),
        opencode: true,
        grok: true,
    };
    let mut category = Category {
        overlay: Overlay::Absent,
        entries: ["existing", "fresh"]
            .map(|name| Entry {
                item: Plugin {
                    name: name.into(),
                    marketplace: "example/kit".into(),
                    marketplace_id: "kit".into(),
                },
                harnesses: vec![Claude, Codex, Opencode, Grok],
            })
            .to_vec(),
    };
    let failed = clients.plugins(dir, dir, &category, true, |rules| {
        assert_eq!(rules.len(), 2);
        Err(Error::other("rule conflict"))
    });
    assert_eq!(failed.unwrap_err().to_string(), "rule conflict");
    let lock = dir.join("plugins.lock.json");
    assert!(!lock.exists());
    let calls = fs::read_to_string(dir.join("calls"))?;
    assert_eq!(calls.matches("marketplace add example/kit").count(), 2);
    assert_eq!(
        calls
            .matches("codex plugin marketplace upgrade kit")
            .count(),
        1
    );
    assert_eq!(calls.matches("claude plugin update").count(), 2);
    assert!(calls.contains("codex plugin add fresh@kit"));
    assert!(!calls.contains("grok"));
    let journal = dir.join("plugins.lock.json.installs");
    let records: Vec<Value> = serde_json::from_slice(&fs::read(&journal)?)?;
    assert_eq!(records.len(), 2);
    assert!(
        records
            .iter()
            .all(|r| r["entry"]["name"] == "fresh" && r["state"] == "installed")
    );
    category.entries.clear();
    clients.plugins(dir, dir, &category, false, |_| Ok(()))?;
    let calls = fs::read_to_string(dir.join("calls"))?;
    assert!(
        calls.ends_with("claude plugin uninstall -y fresh@kit\ncodex plugin remove fresh@kit\n")
    );
    assert!(!calls.contains("remove existing") && !calls.contains("uninstall -y existing"));
    assert!(!calls.contains("grok"));
    assert!(lock.exists() && !journal.exists());
    fs::write(
        dir.join("claude"),
        "#!/bin/sh\necho 'repository not found: private-detail' >&2\nexit 1\n",
    )?;
    category.entries.push(Entry {
        item: Plugin {
            name: "new".into(),
            marketplace: "example/kit".into(),
            marketplace_id: "kit".into(),
        },
        harnesses: vec![Claude],
    });
    let error = clients
        .plugins(dir, dir, &category, false, |_| {
            Err(Error::other("rule conflict"))
        })
        .unwrap_err()
        .to_string();
    assert!(error.contains("marketplace add example/kit (exit 1): repository not found"));
    assert!(error.contains("install new@kit") && error.contains("rule conflict"));
    assert!(!error.contains("private-detail"));
    Ok(())
}

use serde_json::json;
use std::{
    path::{Path, PathBuf},
    process::Command,
};

struct Setup {
    _owner: tempfile::TempDir,
    home: PathBuf,
    lock: PathBuf,
}

fn shared() -> Value {
    json!([{"marketplace":"fixture/kit","name":"one"},{"marketplace":"fixture/kit","name":"two"}])
}
fn locked(name: &str, market: &str, clients: Value) -> Value {
    json!({"marketplace":format!("fixture/{market}"),"marketplaceId":market,"name":name,"harnesses":clients})
}
fn write_layers(repo: &Path, base: Value, personal: Value) -> io::Result<()> {
    fs::create_dir_all(repo.join("agents"))?;
    fs::write(repo.join("agents/layers.json"),json!({"base":{"plugins":base},"devbox":{},"workstation":{},"personal":{"plugins":personal}}).to_string())
}
impl Setup {
    fn new() -> io::Result<Self> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().canonicalize()?;
        for dir in [
            ".config/dotfiles",
            "bin",
            ".local/state/dotfiles/agents",
            ".codex",
        ] {
            fs::create_dir_all(home.join(dir))?;
        }
        let lock = home.join(".local/state/dotfiles/agents/plugins.lock.json");
        fs::write(home.join(".config/dotfiles/profile"), "devbox\n")?;
        fs::write(home.join(".codex/auth.json"), "private-value")?;
        write_layers(&home, shared(), json!([]))?;
        for name in ["claude", "codex"] {
            let path = home.join("bin").join(name);
            fs::write(
                &path,
                r#"#!/bin/sh
set -eu
cd "$HOME"
call="${0##*/} $*"
echo "$call" >> calls
if [ -f failures ]; then
    while IFS= read -r item; do
        if [ "$call" = "$item" ]; then /bin/cat reason >&2; exit 1; fi
    done < failures
fi
case "$call" in
 'claude plugin list --json') echo '[]' ;;
 'codex plugin list --json') if [ -f existing ]; then /bin/cat existing; else echo '{"installed":[]}'; fi ;;
 'codex plugin list --marketplace kit --json') echo '{"installed":[{"name":"one","marketplaceName":"kit","version":"1","installed":true},{"name":"two","marketplaceName":"kit","version":"1","installed":true}]}' ;;
 'codex plugin list --marketplace '*' --json') echo '{"installed":[]}' ;;
 *' plugin marketplace add '*|*' plugin marketplace upgrade '*|*' plugin add '*|*' plugin remove '*|*' plugin install '*|*' plugin update '*|*' plugin uninstall '*) ;;
 *) exit 2 ;;
esac
"#,
            )?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self {
            _owner: tmp,
            home,
            lock,
        })
    }
    fn fail(&self, commands: &[&str], reason: &str) -> io::Result<()> {
        fs::write(
            self.home.join("failures"),
            format!("{}\n", commands.join("\n")),
        )?;
        fs::write(self.home.join("reason"), reason)
    }
    fn run(&self, repo: &Path, update: bool, exit: i32) -> io::Result<(String, String)> {
        fs::write(self.home.join("calls"), "")?;
        let mut command = Command::new(env!("CARGO_BIN_EXE_dotfiles"));
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", self.home.join("bin"))
            .current_dir(repo)
            .args(["agents", "sync"]);
        if update {
            command.arg("--update");
        }
        let out = command.output()?;
        let message = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!message.contains("private-value"));
        assert_eq!(out.status.code(), Some(exit), "{message}");
        assert_eq!(message.contains("Done."), exit == 0);
        assert_eq!(
            fs::read_to_string(self.home.join(".codex/auth.json"))?,
            "private-value"
        );
        Ok((fs::read_to_string(self.home.join("calls"))?, message))
    }
    fn saved(&self) -> io::Result<Value> {
        Ok(serde_json::from_slice(&fs::read(&self.lock)?)?)
    }
}

const INSTALL: &str = "claude plugin marketplace add fixture/kit\nclaude plugin list --json\nclaude plugin install one@kit\nclaude plugin install two@kit\ncodex plugin marketplace add fixture/kit\ncodex plugin list --json\ncodex plugin add one@kit\ncodex plugin add two@kit\ncodex plugin list --marketplace kit --json\n";
const UPGRADE: &str = "codex plugin marketplace upgrade kit\n";
const REFRESH: &str = "claude plugin update one@kit -y\nclaude plugin update two@kit -y\n";

#[test]
fn install_and_update_follow_client_order_and_skip_failed_refreshes() -> io::Result<()> {
    let t = Setup::new()?;
    let home = &t.home;
    let (calls, out) = t.run(home, false, 0)?;
    assert_eq!(calls, INSTALL);
    assert!(out.contains("Initializing managed plugin lock without removing existing plugins"));
    assert!(out.contains("Plugin layers: base, devbox"));
    let both = json!(["claude", "codex"]);
    assert_eq!(
        t.saved()?,
        json!({"version":1,"plugins":[locked("one","kit",both.clone()),locked("two","kit",both.clone())]})
    );
    let update = INSTALL
        .replace(
            "codex plugin marketplace",
            &format!("{REFRESH}codex plugin marketplace"),
        )
        .replace(
            "codex plugin list --json",
            &format!("{UPGRADE}codex plugin list --json"),
        );
    assert_eq!(t.run(home, true, 0)?.0, update);
    t.fail(
        &[
            "codex plugin marketplace add fixture/kit",
            "claude plugin install one@kit",
        ],
        "repository not found\ntoken=private-value",
    )?;
    let (calls, out) = t.run(home, true, 1)?;
    assert_eq!(
        calls,
        update
            .replace(UPGRADE, "")
            .replace("claude plugin update one@kit -y\n", "")
    );
    assert!(out.contains(
        "Codex plugin marketplace add fixture/kit (exit 1): repository not found; token=[REDACTED]"
    ));
    assert!(out.contains("Claude plugin install one@kit (exit 1)"));
    let previous=json!({"version":1,"plugins":[locked("one","kit",both.clone()),locked("two","kit",both.clone()),locked("retired","old",both)]}).to_string();
    fs::write(&t.lock, &previous)?;
    for (command, reason) in [
        (
            "claude plugin marketplace add fixture/kit",
            "install failed",
        ),
        ("claude plugin update one@kit -y", "stale cache locked"),
        ("codex plugin marketplace upgrade kit", "upgrade failed"),
    ] {
        t.fail(&[command], reason)?;
        let (calls, out) = t.run(home, true, 1)?;
        assert!(out.contains(reason), "{out}");
        assert!(!calls.contains("retired"));
        if command.contains("marketplace add") {
            assert_eq!(calls, update.replace(REFRESH, ""));
        }
        assert_eq!(fs::read_to_string(&t.lock)?, previous);
    }
    Ok(())
}

#[test]
fn local_path_plugins_keep_ownership_until_the_declaring_checkout_retires_them() -> io::Result<()> {
    let t = Setup::new()?;
    let home = &t.home;
    let other = home.join("other");
    write_layers(&other, shared(), json!([]))?;
    let local = home.join("agents/local.json");
    fs::write(
        &local,
        r#"{"plugins":[{"marketplace":"/srv/fixture/market","marketplaceId":"market","name":"local"}]}"#,
    )?;
    let (calls, out) = t.run(home, true, 0)?;
    assert!(out.contains("Plugin layers: base, devbox, local"));
    assert!(calls.contains("claude plugin install two@kit\nclaude plugin install local@market"));
    assert!(calls.contains("claude plugin update local@market -y"));
    assert_eq!(
        calls
            .lines()
            .filter(|l| l.starts_with("codex") && l.contains("market") && !l.contains("kit"))
            .collect::<Vec<_>>(),
        [
            "codex plugin marketplace add /srv/fixture/market",
            "codex plugin add local@market",
            "codex plugin list --marketplace market --json"
        ]
    );
    t.run(home, false, 0)?;
    t.run(&other, false, 0)?;
    fs::write(&local, r#"{"skills":[]}"#)?;
    for repo in [home, &other] {
        assert!(!t.run(repo, false, 0)?.0.contains("remove local"));
        assert_eq!(
            t.saved()?["plugins"][2]["harnesses"],
            json!(["claude", "codex"])
        );
    }
    fs::write(&local, r#"{"plugins":[]}"#)?;
    assert!(
        t.run(home, false, 0)?.0.ends_with(
            "claude plugin uninstall -y local@market\ncodex plugin remove local@market\n"
        )
    );
    Ok(())
}

#[test]
fn failed_inventory_and_partial_installs_never_claim_preexisting_plugins() -> io::Result<()> {
    for unknown in [false, true] {
        let t = Setup::new()?;
        let home = &t.home;
        if unknown {
            t.fail(
                &["claude plugin list --json", "codex plugin add two@kit"],
                "offline",
            )?;
        } else {
            fs::write(
                home.join("existing"),
                r#"{"installed":[{"name":"one","marketplaceName":"kit"},{"name":"two","marketplaceName":"kit"}]}"#,
            )?;
            t.fail(&["claude plugin install two@kit"], "install failed")?;
        }
        t.run(home, false, 1)?;
        assert!(!t.lock.exists());
        write_layers(home, json!([]), json!([]))?;
        let (calls, out) = t.run(home, false, 0)?;
        if unknown {
            assert!(out.contains("Unconfirmed install: one@kit:claude"), "{out}");
            assert_eq!(calls, "codex plugin remove one@kit\n");
        } else {
            assert_eq!(calls, "claude plugin uninstall -y one@kit\n");
        }
        assert!(t.run(home, false, 0)?.0.is_empty());
    }
    Ok(())
}

#[test]
fn recovered_overlay_only_retires_confirmed_installs_in_the_original_checkout() -> io::Result<()> {
    let t = Setup::new()?;
    let home = &t.home;
    let other = home.join("other");
    write_layers(&other, shared(), json!([]))?;
    let local = home.join("agents/local.json");
    fs::write(
        &local,
        r#"{"plugins":[{"marketplace":"fixture/local","name":"extra"}]}"#,
    )?;
    t.fail(&["codex plugin add extra@local"], "install failed")?;
    t.run(home, false, 1)?;
    let (calls, out) = t.run(&other, false, 0)?;
    assert!(out.contains("Unconfirmed install: extra@local:codex"));
    assert!(!calls.contains("remove extra") && !calls.contains("uninstall -y extra"));
    fs::write(&local, r#"{"plugins":[]}"#)?;
    let calls = t.run(home, false, 0)?.0;
    assert_eq!(
        calls
            .lines()
            .filter(|l| l.contains("extra@"))
            .collect::<Vec<_>>(),
        ["claude plugin uninstall -y extra@local"]
    );
    Ok(())
}

#[test]
fn personal_marketplace_rename_keeps_shared_plugins_and_never_removes_the_marketplace()
-> io::Result<()> {
    for (client, install, remove) in [
        ("claude", "install", "uninstall -y"),
        ("codex", "add", "remove"),
    ] {
        let t = Setup::new()?;
        let home = &t.home;
        let old = locked("custom", "old", json!([client]));
        write_layers(home, shared(), json!([old.clone()]))?;
        assert!(!t.run(home, false, 0)?.0.contains("custom"));
        fs::write(home.join(".config/dotfiles/profile"), "devbox personal\n")?;
        let (calls, out) = t.run(home, false, 0)?;
        assert!(out.contains("Plugin layers: base, devbox, personal"));
        assert!(calls.contains(&format!("{client} plugin marketplace add fixture/old")));
        assert_eq!(
            calls
                .lines()
                .filter(|line| line.contains("custom"))
                .collect::<Vec<_>>(),
            [format!("{client} plugin {install} custom@old")]
        );
        let before = fs::read(&t.lock)?;
        let mut new = old;
        new["marketplaceId"] = json!("new");
        write_layers(home, shared(), json!([new]))?;
        t.fail(
            &[&format!("{client} plugin {install} custom@new")],
            "marketplace not found",
        )?;
        let (calls, out) = t.run(home, false, 1)?;
        assert!(out.contains("marketplace ID changed from old to new"));
        assert_eq!(fs::read(&t.lock)?, before);
        assert!(!calls.contains("remove") && !calls.contains("uninstall"));
        t.fail(&[], "")?;
        let calls = t.run(home, false, 0)?.0 + &t.run(home, false, 0)?.0;
        assert_eq!(
            calls
                .lines()
                .filter(|l| l.contains("remove") || l.contains("uninstall"))
                .collect::<Vec<_>>(),
            [format!("{client} plugin {remove} custom@old")]
        );
    }
    Ok(())
}

#[test]
fn conflicting_layer_definitions_stop_before_any_client_and_identical_ones_collapse()
-> io::Result<()> {
    let t = Setup::new()?;
    let home = &t.home;
    fs::write(home.join(".config/dotfiles/profile"), "devbox personal\n")?;
    for (row, reason) in [
        (
            json!({"marketplace":"fixture/kit","name":"one","harnesses":["claude"]}),
            "one@kit is defined more than once",
        ),
        (
            json!({"marketplace":"fixture/kit","name":"three","marketplaceId":"other"}),
            "registered as both kit and other",
        ),
    ] {
        write_layers(home, shared(), json!([row]))?;
        let (calls, out) = t.run(home, false, 1)?;
        assert!(calls.is_empty());
        assert!(out.contains(reason), "{out}");
    }
    write_layers(home, shared(), shared())?;
    assert_eq!(t.run(home, false, 0)?.0, INSTALL);
    Ok(())
}

#[test]
fn removals_defer_absent_clients_and_only_accept_known_uninstall_responses() -> io::Result<()> {
    let t = Setup::new()?;
    let home = &t.home;
    let both = json!(["claude", "codex"]);
    let one = locked("one", "kit", both.clone());
    let retired = locked("retired", "old", both.clone());
    let previous = json!({"version":1,"plugins":[one,retired]}).to_string();
    fs::write(&t.lock, &previous)?;
    let uninstall = "claude plugin uninstall -y retired@old";
    t.fail(&[uninstall], "remove failed")?;
    let (calls, out) = t.run(home, false, 1)?;
    assert!(calls.contains(uninstall) && out.contains("remove failed"));
    assert_eq!(fs::read_to_string(&t.lock)?, previous);
    for reason in [
        "not found in installed plugins",
        "is not installed in user scope",
    ] {
        let t = Setup::new()?;
        let home = &t.home;
        fs::write(&t.lock, &previous)?;
        t.fail(&[uninstall], reason)?;
        fs::rename(home.join("bin/codex"), home.join("offline"))?;
        let (calls, out) = t.run(home, false, 0)?;
        assert!(calls.contains(uninstall) && !calls.contains("codex"));
        assert!(
            out.contains("retired@old is already uninstalled")
                && out.contains("Skipping Codex plugin removal")
        );
        assert_eq!(
            t.saved()?["plugins"],
            json!([
                one,
                locked("two", "kit", json!(["claude"])),
                locked("retired", "old", json!(["codex"]))
            ])
        );
        fs::rename(home.join("offline"), home.join("bin/codex"))?;
        assert_eq!(
            t.run(home, false, 0)?.0,
            format!("{INSTALL}codex plugin remove retired@old\n")
        );
        assert_eq!(
            t.saved()?["plugins"],
            json!([one, locked("two", "kit", both.clone())])
        );
    }
    Ok(())
}

#[test]
fn invalid_plugin_locks_stop_before_installation() -> io::Result<()> {
    let t = Setup::new()?;
    for invalid in [
        locked("../escape", "kit", json!(["claude"])),
        json!({"name":"one","marketplace":"fixture/kit","marketplaceId":"kit"}),
    ] {
        let before = json!({"version":1,"plugins":[invalid]}).to_string();
        fs::write(&t.lock, &before)?;
        let (calls, out) = t.run(&t.home, false, 1)?;
        assert!(calls.is_empty() && out.contains("Invalid managed plugin lock"));
        assert_eq!(fs::read_to_string(&t.lock)?, before);
    }
    Ok(())
}

#[test]
fn rule_composition_filters_clients_and_keeps_the_last_complete_file() -> io::Result<()> {
    let t = Setup::new()?;
    let home = &t.home;
    let one = locked("one", "kit", json!(["codex"]));
    let two = locked("two", "kit", json!(["claude"]));
    write_layers(home, json!([one, two]), json!([]))?;
    for name in ["one", "two"] {
        let rules = home
            .join(".codex/plugins/cache/kit")
            .join(name)
            .join("1/rules");
        fs::create_dir_all(&rules)?;
        fs::write(rules.join("rule.md"), format!("## {name}\n"))?;
    }
    let file = home.join(".codex/AGENTS.md");
    t.run(home, false, 0)?;
    assert_eq!(fs::read_to_string(&file)?, "## one\n");
    let before = fs::read(&t.lock)?;
    write_layers(
        home,
        json!([one, locked("extra", "other", json!(["codex"]))]),
        json!([]),
    )?;
    t.fail(
        &["codex plugin list --marketplace other --json"],
        "unavailable",
    )?;
    let (_, out) = t.run(home, false, 1)?;
    assert!(out.contains("other --json") && out.contains("unavailable"));
    assert_eq!(fs::read_to_string(file)?, "## one\n");
    assert_eq!(fs::read(&t.lock)?, before);
    Ok(())
}

#[test]
fn grok_sync_without_other_clients_updates_and_retires_owned_files() -> io::Result<()> {
    let t = Setup::new()?;
    let home = &t.home;
    fs::rename(home.join("bin/codex"), home.join("bin/grok"))?;
    fs::remove_file(home.join("bin/claude"))?;
    fs::write(home.join(".config/dotfiles/profile"), "workstation\n")?;
    if !cfg!(target_os = "macos") {
        assert!(
            t.run(home, false, 3)?
                .1
                .contains("workstation requires macOS")
        );
        assert!(!home.join(".grok").exists() && !home.join(".cursor").exists());
        return Ok(());
    }
    let root = home.join("portable");
    fs::create_dir_all(root.join("skills/demo"))?;
    fs::create_dir(root.join("rules"))?;
    fs::write(root.join("skills/demo/SKILL.md"), "First")?;
    fs::write(root.join("rules/guide.md"), "A rule")?;
    fs::write(
        root.join("plugin.json"),
        r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"kit"}"#,
    )?;
    let entry =
        json!({"name":"kit","marketplaceId":"demo","marketplace":root,"harnesses":["grok"]});
    write_layers(home, json!([entry]), json!([]))?;
    let config = home.join(".grok/config.toml");
    let link = home.join(".grok/plugins/kit");
    let copy = home.join(".cursor/plugins/local/kit");
    let check = || {
        Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .env("HOME", home)
            .env("PATH", home.join("bin"))
            .current_dir(home)
            .args(["agents", "check"])
            .output()
    };
    assert!(!check()?.status.success());
    assert!(!config.exists() && !copy.exists());
    fs::create_dir(home.join(".grok"))?;
    let user = "# local\n[plugins]\nenabled = [\"user\"]\n";
    fs::write(&config, user)?;
    fs::rename(home.join("bin/grok"), home.join("held"))?;
    write_layers(home, json!([]), json!([]))?;
    assert!(!check()?.status.success());
    assert_eq!(fs::read_to_string(&config)?, user);
    t.run(home, false, 0)?;
    assert!(fs::read_to_string(&config)?.contains("[compat.claude]"));
    assert!(check()?.status.success());
    write_layers(home, json!([entry]), json!([]))?;
    let manual = user.replace("user", "kit");
    fs::write(&config, &manual)?;
    t.run(home, false, 0)?;
    assert!(check()?.status.success());
    assert!(fs::read_to_string(&config)?.starts_with(&manual));
    assert!(!home.join(".grok/plugins").exists());
    assert!(!home.join(".local/state/dotfiles/agents/grok.json").exists());
    let mcp = r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json","mcpServers":{"demo":{"type":"streamable-http","url":"https://example.org/mcp"}}}"#;
    fs::write(root.join("mcp.json"), mcp)?;
    let adapted = home.join(".local/share/dotfiles/grok/kit");
    t.run(home, false, 0)?;
    assert!(!adapted.exists());
    fs::rename(home.join("held"), home.join("bin/grok"))?;
    t.run(home, false, 1)?;
    assert!(adapted.exists());
    fs::rename(home.join("bin/grok"), home.join("held"))?;
    write_layers(home, json!([]), json!([]))?;
    t.run(home, false, 0)?;
    assert!(!adapted.exists());
    assert!(fs::read_to_string(&config)?.starts_with(&manual));
    fs::remove_file(root.join("mcp.json"))?;
    write_layers(home, json!([entry]), json!([]))?;
    fs::write(&config, user)?;
    fs::rename(home.join("held"), home.join("bin/grok"))?;
    assert!(t.run(home, false, 0)?.0.is_empty());
    assert_eq!(fs::read_link(&link)?, root);
    let first = fs::read_to_string(&config)?;
    assert!(first.contains(root.join("rules").to_str().unwrap()));
    assert!(first.contains("user") && first.contains("kit"));
    assert!(fs::read_to_string(copy.join("rules/guide.mdc"))?.contains("alwaysApply: true"));
    assert!(!home.join(".claude").exists() && !home.join(".config/opencode").exists());
    assert!(check()?.status.success());
    t.run(home, false, 0)?;
    assert_eq!(fs::read_to_string(&config)?, first);
    fs::write(root.join("skills/demo/SKILL.md"), "Second")?;
    fs::write(root.join("mcp.json"), mcp)?;
    assert!(!check()?.status.success());
    assert_eq!(
        fs::read_to_string(copy.join("skills/demo/SKILL.md"))?,
        "First"
    );
    t.run(home, true, 0)?;
    assert_eq!(fs::read_to_string(link.join(".mcp.json"))?, mcp);
    assert_eq!(fs::read_to_string(copy.join("mcp.json"))?, mcp);
    assert_eq!(
        fs::read_to_string(copy.join("skills/demo/SKILL.md"))?,
        "Second"
    );
    assert!(!root.join(".mcp.json").exists());
    assert!(check()?.status.success());
    let dest = fs::read_link(&link)?;
    fs::remove_file(&link)?;
    std::os::unix::fs::symlink(home.join("mine"), &link)?;
    t.run(home, false, 1)?;
    assert_eq!(fs::read_link(&link)?, home.join("mine"));
    fs::remove_file(&link)?;
    t.run(home, false, 0)?;
    assert_eq!(fs::read_link(&link)?, dest);
    write_layers(home, json!([]), json!([]))?;
    fs::remove_file(home.join("bin/grok"))?;
    assert!(!check()?.status.success());
    t.run(home, false, 0)?;
    assert!(!link.is_symlink() && !copy.exists() && !dest.exists());
    let retired = fs::read_to_string(config)?;
    assert!(retired.starts_with(user) && !retired.contains("kit"));
    for vendor in ["claude", "cursor", "codex"] {
        let settings: toml::Value = toml::from_str(&retired).unwrap();
        for key in ["skills", "rules", "agents", "mcps", "hooks", "sessions"] {
            assert_eq!(settings["compat"][vendor][key].as_bool(), Some(false));
        }
    }
    assert!(root.join("plugin.json").exists());
    Ok(())
}

#[test]
fn opencode_sync_and_check_need_no_vendor_clients_or_marketplaces() -> io::Result<()> {
    let t = Setup::new()?;
    let home = &t.home;
    fs::rename(home.join("bin/codex"), home.join("bin/opencode"))?;
    fs::remove_file(home.join("bin/claude"))?;
    let source = home.join("portable");
    fs::create_dir_all(source.join("skills/demo"))?;
    fs::create_dir(source.join("rules"))?;
    fs::write(source.join("rules/guide.md"), "A rule")?;
    fs::write(
        source.join("plugin.json"),
        r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"kit"}"#,
    )?;
    fs::write(
        source.join("mcp.json"),
        r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json","mcpServers":{"demo":{"type":"streamable-http","url":"https://example.org/mcp"}}}"#,
    )?;
    let entry =
        json!({"name":"kit","marketplaceId":"demo","marketplace":source,"harnesses":["opencode"]});
    write_layers(home, json!([entry]), json!([]))?;
    let file = home.join(".config/opencode/opencode.jsonc");
    let check = || {
        Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .env("HOME", home)
            .env("PATH", home.join("bin"))
            .current_dir(home)
            .args(["agents", "check"])
            .output()
    };
    assert!(t.run(home, false, 0)?.0.is_empty());
    assert!(!home.join(".claude").exists());
    let original = fs::read_to_string(&file)?;
    let settings: Value = serde_json::from_str(original.split_once('\n').unwrap().1)?;
    assert_eq!(settings["skills"], json!([source.join("skills")]));
    assert_eq!(settings["instructions"], json!([source.join("rules/*.md")]));
    assert_eq!(
        settings["mcp"]["servers"]["demo"]["url"],
        "https://example.org/mcp"
    );
    assert!(t.run(home, true, 0)?.0.is_empty());
    assert_eq!(fs::read_to_string(&file)?, original);
    let result = check()?;
    assert!(result.status.success(), "{result:?}");
    fs::write(
        source.join("plugin.json"),
        r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"other"}"#,
    )?;
    assert!(!check()?.status.success());
    t.run(home, false, 1)?;
    assert_eq!(fs::read_to_string(&file)?, original);
    Ok(())
}

#[test]
fn opencode_restart_notice_appears_only_when_sync_changes_service_settings() -> io::Result<()> {
    let t = Setup::new()?;
    let home = &t.home;
    fs::rename(home.join("bin/codex"), home.join("bin/opencode"))?;
    fs::remove_file(home.join("bin/claude"))?;
    write_layers(home, json!([]), json!([]))?;
    let notice = "Restart the OpenCode service when idle";
    let service = home.join(".config/opencode/service.json");
    for changed in [true, false] {
        assert_eq!(t.run(home, false, 0)?.1.contains(notice), changed);
    }
    fs::write(&service, "{}")?;
    let out = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
        .env_clear()
        .env("HOME", home)
        .env("PATH", home.join("bin"))
        .current_dir(home)
        .args(["agents", "check"])
        .output()?;
    let text = [out.stdout, out.stderr].concat();
    let text = String::from_utf8_lossy(&text);
    assert!(!out.status.success() && text.contains("service.json"));
    assert!(!text.contains(notice), "{text}");
    assert_eq!(fs::read_to_string(&service)?, "{}");
    let (calls, out) = t.run(home, false, 0)?;
    assert!(calls.is_empty() && out.contains(notice), "{calls}{out}");
    Ok(())
}

#[test]
fn opencode_keeps_reachable_plugins_when_one_source_fails() -> io::Result<()> {
    for installed in [false, true] {
        let t = Setup::new()?;
        let home = &t.home;
        fs::rename(home.join("bin/codex"), home.join("bin/opencode"))?;
        fs::remove_file(home.join("bin/claude"))?;
        let portable = |root: &Path, name: &str| -> io::Result<()> {
            fs::create_dir_all(root.join("skills/demo"))?;
            fs::create_dir(root.join("rules"))?;
            fs::write(root.join("rules/guide.md"), "A rule")?;
            fs::write(
                root.join("plugin.json"),
                json!({"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":name}).to_string(),
            )?;
            fs::write(
                root.join("mcp.json"),
                json!({"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json","mcpServers":{name:{"type":"streamable-http","url":format!("https://{name}.example.org/mcp")}}}).to_string(),
            )
        };
        let entry = |name: &str, source: Value| json!({"name":name,"marketplaceId":name,"marketplace":source,"harnesses":["opencode"]});
        let good = home.join("good");
        portable(&good, "good")?;
        // The checkout sync would clone for this Git source.
        let checkout = home.join(".local/share/agent-plugins/lost");
        let file = home.join(".config/opencode/opencode.jsonc");
        let settings = || -> io::Result<Value> {
            let text = fs::read_to_string(&file)?;
            Ok(serde_json::from_str(text.split_once('\n').unwrap().1)?)
        };
        let mut before = json!({});
        if installed {
            portable(&checkout, "lost")?;
            write_layers(
                home,
                json!([entry("lost", json!(checkout)), entry("good", json!(good)),]),
                json!([]),
            )?;
            t.run(home, false, 0)?;
            before = settings()?;
            assert_eq!(before["skills"].as_array().unwrap().len(), 2);
        }
        // Git is not on PATH here, so this source is unreachable.
        write_layers(
            home,
            json!([
                entry("lost", json!("fixture/lost")),
                entry("good", json!(good)),
            ]),
            json!([]),
        )?;
        fs::write(
            good.join("mcp.json"),
            fs::read_to_string(good.join("mcp.json"))?.replace("good.example", "new.example"),
        )?;
        fs::create_dir_all(home.join(".config/opencode"))?;
        fs::write(home.join(".config/opencode/service.json"), "{}")?;
        let (_, out) = t.run(home, true, 1)?;
        assert!(out.contains("OpenCode plugin lost:"), "{out}");
        let service = fs::read_to_string(home.join(".config/opencode/service.json"))?;
        assert!(service.contains("OPENCODE_DISABLE_CLAUDE_CODE_PROMPT"));
        let after = settings()?;
        assert_eq!(
            after["mcp"]["servers"]["good"]["url"],
            "https://new.example.org/mcp"
        );
        if installed {
            for key in ["skills", "instructions"] {
                assert_eq!(after[key], before[key]);
            }
            assert_eq!(
                after["mcp"]["servers"]["lost"],
                before["mcp"]["servers"]["lost"]
            );
        } else {
            assert_eq!(after["skills"], json!([good.join("skills")]));
            assert_eq!(after["instructions"], json!([good.join("rules/*.md")]));
        }
        let text = fs::read_to_string(&file)?;
        t.run(home, false, 1)?;
        assert_eq!(fs::read_to_string(&file)?, text);
        assert!(!t.lock.exists() || installed);

        // Dropping the source also drops what sync kept for it.
        write_layers(home, json!([entry("good", json!(good))]), json!([]))?;
        t.run(home, false, 0)?;
        assert_eq!(settings()?["skills"], json!([good.join("skills")]));
        assert!(settings()?["mcp"]["servers"]["lost"].is_null());
    }
    Ok(())
}

#[test]
fn opencode_runs_after_other_clients_fail_and_blocks_publication_on_error() -> io::Result<()> {
    let t = Setup::new()?;
    let home = &t.home;
    fs::copy(home.join("bin/codex"), home.join("bin/opencode"))?;
    write_layers(
        home,
        json!([locked("one", "kit", json!(["codex"]))]),
        json!([]),
    )?;
    t.fail(&["codex plugin add one@kit"], "install failed")?;
    assert!(t.run(home, false, 1)?.1.contains("install failed"));
    let file = home.join(".config/opencode/opencode.jsonc");
    let before = fs::read(&file)?;
    assert!(!t.lock.exists());
    t.fail(&[], "")?;
    write_layers(
        home,
        json!([{"name":"one","marketplaceId":"kit","marketplace":home.join("missing"), "harnesses":["opencode"]}]),
        json!([]),
    )?;
    assert!(t.run(home, false, 1)?.1.contains("Missing plugin manifest"));
    assert!(!t.lock.exists());
    assert_eq!(fs::read(file)?, before);
    Ok(())
}
