use dotfiles::{
    catalog::{Category, OAuth, Overlay, Remote, Server, Transport},
    clients::Clients,
    ownership::{Entry, Harness::*},
};
use std::{env, fs, io, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn reconcile_oauth_and_retry_login() -> io::Result<()> {
    if env::var_os("DOTFILES_MCP_FIXTURE").is_none() {
        let status = Command::new(env::current_exe()?)
            .args(["--exact", "reconcile_oauth_and_retry_login"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("DOTFILES_MCP_FIXTURE", "1")
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    env::set_current_dir(tmp.path())?;
    let dir = env::current_dir()?;
    let client = |name: &str| -> io::Result<_> {
        let path = dir.join(name);
        fs::write(
            &path,
            r#"#!/bin/sh
set -eu
echo "${0##*/} $*" >> calls
case "${0##*/} $*" in
  'claude mcp get work') echo '  URL: https://example.org/mcp' ;;
  'claude mcp remove -s user work') rm -f .claude.json ;;
  'claude mcp add-json -s user work -') cat > restored ;;
  'claude mcp add-json '*) if [ -f reject ]; then exit 1; fi ;;
  'codex mcp get work')
    if [ ! -e added ]; then echo "Error: No MCP server named 'work' found." >&2; exit 1; fi
    echo '  url: https://example.org/mcp' ;;
  'codex mcp add '*)
    touch added
    exit 1 ;;
esac
"#,
        )?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        Ok(path)
    };
    let clients = Clients {
        claude: Some(client("claude")?),
        codex: Some(client("codex")?),
        opencode: false,
        grok: false,
    };
    let category = Category {
        overlay: Overlay::Absent,
        entries: vec![Entry {
            item: Server {
                name: "work".into(),
                transport: Transport::Http(Remote {
                    url: "https://example.org/mcp".into(),
                    headers_helper: None,
                    oauth: Some(OAuth {
                        client_id: "client".into(),
                        callback_port: 8080,
                    }),
                }),
            },
            harnesses: vec![Claude, Codex],
        }],
    };
    fs::create_dir(".codex")?;
    fs::write(
        ".codex/config.toml",
        "[mcp_servers.work.oauth]\nclient_id='client'\ncallback_url='http://localhost:8080/callback/xyz'\n",
    )?;
    let run = || clients.mcps(&dir, &dir, &dir, &category);
    fs::write(
        ".claude.json",
        r#"{"mcpServers":{"work":{"url":"https://example.org/old"}}}"#,
    )?;
    run()?;
    let calls = fs::read_to_string("calls")?;
    assert!(calls.contains("claude mcp remove -s user work\nclaude mcp add-json -s user work "));
    assert!(calls.contains("codex mcp add -c mcp_oauth_callback_url=\"http://localhost:8080/callback\" work --url https://example.org/mcp --oauth-client-id client"));
    assert_eq!(calls.matches("codex mcp get work").count(), 2);
    fs::write(
        ".claude.json",
        r#"{"mcpServers":{"work":{"oauth":{"clientId":"client","callbackPort":8080}}}}"#,
    )?;
    fs::write("calls", "")?;
    run()?;
    assert_eq!(
        fs::read_to_string("calls")?,
        "claude mcp get work\ncodex mcp get work\n"
    );
    let before = fs::read("mcps.lock.json")?;
    fs::write(
        ".codex/config.toml",
        "[mcp_servers.work.oauth]\nclient_id='other'\n",
    )?;
    assert!(run().is_err());
    assert_eq!(fs::read("mcps.lock.json")?, before);
    fs::write("reject", "")?;
    fs::write(
        ".claude.json",
        r#"{"mcpServers":{"work":{"url":"https://example.org/old"}}}"#,
    )?;
    assert!(run().is_err());
    assert_eq!(
        fs::read_to_string("restored")?,
        r#"{"url":"https://example.org/old"}"#
    );
    let mut plain = category;
    plain.entries[0].harnesses = vec![Codex];
    if let Transport::Http(remote) = &mut plain.entries[0].item.transport {
        remote.oauth = None;
    }
    fs::write(
        ".codex/config.toml",
        "[mcp_servers.work.oauth]\ncallback_url='http://localhost:8080/callback'\n",
    )?;
    fs::write("calls", "")?;
    assert!(clients.mcps(&dir, &dir, &dir, &plain).is_err());
    assert!(fs::read_to_string("calls")?.contains("codex mcp add work --url"));
    Ok(())
}

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

struct Sandbox {
    _temp: tempfile::TempDir,
    home: PathBuf,
    lock: PathBuf,
}

impl Sandbox {
    fn new() -> io::Result<Self> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().canonicalize()?;
        for dir in [
            "bin",
            ".config/dotfiles",
            ".codex",
            ".local/state/dotfiles/agents",
            "agents",
        ] {
            fs::create_dir_all(home.join(dir))?;
        }
        let lock = home.join(".local/state/dotfiles/agents/mcps.lock.json");
        fs::write(home.join(".config/dotfiles/profile"), "devbox\n")?;
        fs::write(home.join(".codex/auth.json"), "private-value")?;
        for name in ["claude", "codex"] {
            let path = home.join("bin").join(name);
            fs::write(
                &path,
                r#"#!/bin/sh
set -eu
cd "$HOME"
client=${0##*/}
echo "$client $*" >> calls
case "$1 $2" in
 'mcp get')
    if [ ! -f "$client.$3" ]; then
      if [ "$client" = claude ]; then echo "No MCP server named \"$3\"." >&2
      else echo "Error: No MCP server named '$3' found." >&2; fi
      exit 1
    fi
    /bin/cat "$client.$3" ;;
 'mcp add'|'mcp add-json')
    if [ -f "$client.fail" ]; then echo 'connection refused token=private-value' >&2; exit 6; fi
    if [ "$client" = claude ]; then
        case "$3" in
          -t) name=$7 ;;
          -s) name=$5 ;;
          *) exit 2 ;;
        esac
        echo 'URL: https://example.org/mcp' > "$client.$name"
    else
        name=$3
        if [ "$name" = -c ]; then name=$5; fi
        echo 'url: https://example.org/mcp' > "$client.$name"
        if [ -f login ]; then exit 1; fi
    fi
    if [ "$name" = paper ]; then
        if [ "$client" = claude ]; then printf 'Command: %s/.paper/bin/paper\nArgs: mcp\n' "$HOME" > claude.paper
        else printf 'command: %s/.paper/bin/paper\nargs: mcp\n' "$HOME" > codex.paper; fi
    fi ;;
 'mcp remove')
    if [ -f busy ]; then echo 'remove failed' >&2; exit 1; fi
    if [ "$client" = claude ]; then /bin/rm "claude.$5"; else /bin/rm "codex.$3"; fi ;;
 *) exit 3 ;;
esac
"#,
            )?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self {
            _temp: tmp,
            home,
            lock,
        })
    }
    fn catalog(&self, base: Value) -> io::Result<()> {
        fs::write(self.home.join("agents/layers.json"),json!({"base":{"mcps":base},"devbox":{},"workstation":{},"personal":{"mcps":[{"name":"personal","url":"https://example.org/mcp","harnesses":["claude"]}]}}).to_string())
    }
    fn run(&self, repo: &Path, expected: i32) -> io::Result<(String, String)> {
        fs::write(self.home.join("calls"), "")?;
        let out = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", self.home.join("bin"))
            .current_dir(repo)
            .args(["agents", "sync"])
            .output()?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!text.contains("private-value"));
        assert_eq!(out.status.code(), Some(expected), "{text}");
        assert_eq!(text.contains("Done."), expected == 0);
        assert_eq!(
            fs::read_to_string(self.home.join(".codex/auth.json"))?,
            "private-value"
        );
        Ok((fs::read_to_string(self.home.join("calls"))?, text))
    }
    fn saved(&self) -> io::Result<Value> {
        Ok(serde_json::from_slice(&fs::read(&self.lock)?)?)
    }
}

#[test]
fn http_install_recheck_replace_and_retry_deferred_removal() -> io::Result<()> {
    let t = Sandbox::new()?;
    let home = &t.home;
    let run = |exit| t.run(home, exit);
    t.catalog(json!([{"name":"work","url":"https://example.org/mcp"}]))?;
    let (calls, out) = run(0)?;
    assert!(
        out.contains("MCP layers: base, devbox") && out.contains("Initializing managed MCP lock")
    );
    assert_eq!(
        calls,
        "claude mcp get work\nclaude mcp add -t http -s user work https://example.org/mcp\ncodex mcp get work\ncodex mcp add work --url https://example.org/mcp\n"
    );
    assert_eq!(
        t.saved()?,
        json!({"version":1,"mcps":[{"name":"work","harnesses":["claude","codex"]}]})
    );
    let (calls, out) = run(0)?;
    assert_eq!(calls, "claude mcp get work\ncodex mcp get work\n");
    assert_eq!(out.matches("work is already configured").count(), 2);
    fs::write(home.join("claude.work"), "URL: https://old.example.org")?;
    assert!(run(1)?.1.contains("Cannot safely replace"));
    fs::write(
        home.join(".claude.json"),
        r#"{"mcpServers":{"work":{"url":"https://old.example.org"}}}"#,
    )?;
    assert_eq!(
        run(0)?.0,
        "claude mcp get work\nclaude mcp remove -s user work\nclaude mcp add -t http -s user work https://example.org/mcp\ncodex mcp get work\n"
    );
    fs::rename(home.join("bin/codex"), home.join("absent"))?;
    t.catalog(json!([{"name":"next","url":"https://example.org/mcp"}]))?;
    let (calls, out) = run(0)?;
    assert!(calls.ends_with("claude mcp get work\nclaude mcp remove -s user work\n"));
    assert!(out.contains("Skipping Codex MCP removal"));
    assert_eq!(
        t.saved()?["mcps"],
        json!([{"name":"next","harnesses":["claude"]},{"name":"work","harnesses":["codex"]}])
    );
    fs::rename(home.join("absent"), home.join("bin/codex"))?;
    assert_eq!(
        run(0)?.0,
        "claude mcp get next\ncodex mcp get next\ncodex mcp add next --url https://example.org/mcp\ncodex mcp get work\ncodex mcp remove work\n"
    );
    assert_eq!(
        t.saved()?["mcps"],
        json!([{"name":"next","harnesses":["claude","codex"]}])
    );
    Ok(())
}

#[test]
fn helpers_and_registered_oauth_clients_reconcile_only_on_drift() -> io::Result<()> {
    let t = Sandbox::new()?;
    let home = &t.home;
    let run = || t.run(home, 0);
    let url = "https://example.org/mcp";
    let oauth = json!({"clientId":"client-1","callbackPort":8080});
    t.catalog(json!([{"name":"helper","url":url,"harnesses":["claude"],"headersHelper":"~/bin/helper"},{"name":"work","url":url,"oauth":oauth}]))?;
    let helper = json!({"type":"http","url":url,"headersHelper":home.join("bin/helper")});
    let registered = json!({"type":"http","url":url,"oauth":oauth});
    let add_helper = format!("claude mcp add-json -s user helper {helper}\n");
    let add_work = format!("claude mcp add-json -s user work {registered}\n");
    let codex_add = "codex mcp add -c mcp_oauth_callback_url=\"http://localhost:8080/callback\" work --url https://example.org/mcp --oauth-client-id client-1\n";
    let calls = run()?.0;
    assert_eq!(
        calls,
        format!(
            "claude mcp get helper\n{add_helper}claude mcp get work\n{add_work}codex mcp get work\n{codex_add}"
        )
    );
    let save = |helper: Value, id: &str, port: u16| -> io::Result<()> {
        fs::write(home.join(".claude.json"),json!({"mcpServers":{"helper":helper,"work":{"url":url,"oauth":{"clientId":id,"callbackPort":port}}}}).to_string())?;
        fs::write(
            home.join(".codex/config.toml"),
            format!(
                "[mcp_servers.work.oauth]\nclient_id='{id}'\ncallback_url='http://localhost:{port}/callback/abc'\n"
            ),
        )
    };
    save(helper.clone(), "client-1", 8080)?;
    assert_eq!(
        run()?.0,
        "claude mcp get helper\nclaude mcp get work\ncodex mcp get work\n"
    );
    save(json!({"url":url}), "client-1", 8080)?;
    assert_eq!(
        run()?.0,
        format!(
            "claude mcp get helper\nclaude mcp remove -s user helper\n{add_helper}claude mcp get work\ncodex mcp get work\n"
        )
    );
    for (id, port) in [("old", 8080), ("client-1", 9090)] {
        save(helper.clone(), id, port)?;
        assert_eq!(
            run()?.0,
            format!(
                "claude mcp get helper\nclaude mcp get work\nclaude mcp remove -s user work\n{add_work}codex mcp get work\n{codex_add}"
            )
        );
    }
    Ok(())
}

#[test]
fn failed_adds_hold_removals_and_only_confirmed_additions_are_recovered() -> io::Result<()> {
    let t = Sandbox::new()?;
    let home = &t.home;
    let run = |exit| t.run(home, exit);
    t.catalog(json!([{"name":"work","url":"https://example.org/mcp"}]))?;
    let before = json!({"version":1,"mcps":[{"name":"old","harnesses":["claude"]}]}).to_string();
    fs::write(&t.lock, &before)?;
    fs::write(home.join("claude.old"), "old")?;
    fs::write(home.join("codex.fail"), "")?;
    fs::write(home.join("claude.fail"), "")?;
    let (calls, out) = run(1)?;
    assert!(!calls.contains("old"));
    assert!(out.contains("MCP sync failed"));
    for client in ["Claude", "Codex"] {
        assert!(
            out.contains(&format!(
                "{client}: mcp add work (exit 6): connection refused; token=[REDACTED]"
            )),
            "{out}"
        );
    }
    assert_eq!(fs::read_to_string(&t.lock)?, before);
    fs::remove_file(home.join("claude.fail"))?;
    assert!(!run(1)?.0.contains("old"));
    assert_eq!(fs::read_to_string(&t.lock)?, before);
    t.catalog(json!([]))?;
    fs::write(home.join("busy"), "")?;
    let (calls, out) = run(1)?;
    assert!(calls.contains("claude mcp remove -s user old"));
    assert!(out.contains("remove failed"));
    assert_eq!(fs::read_to_string(&t.lock)?, before);
    fs::remove_file(home.join("busy"))?;
    let calls = run(0)?.0;
    assert!(
        calls.contains("claude mcp remove -s user work") && !calls.contains("codex mcp remove")
    );
    assert_eq!(t.saved()?["mcps"], json!([]));
    fs::remove_file(home.join("codex.fail"))?;
    t.catalog(json!([{"name":"work","url":"https://example.org/mcp"}]))?;
    fs::write(home.join("login"), "")?;
    let (calls, out) = run(0)?;
    assert_eq!(calls.matches("codex mcp get work").count(), 2);
    assert!(out.contains("codex mcp login work"));
    Ok(())
}

#[test]
fn malformed_ownership_prevents_mcp_commands() -> io::Result<()> {
    let t = Sandbox::new()?;
    t.catalog(json!([{"name":"work","url":"https://example.org/mcp"}]))?;
    for (entry, reason) in [
        (json!({"name":"work"}), "explicit harness membership"),
        (
            json!({"name":"../escape","harnesses":["claude"]}),
            "safe names",
        ),
    ] {
        let saved = json!({"version":1,"mcps":[entry]});
        fs::write(&t.lock, saved.to_string())?;
        let (calls, out) = t.run(&t.home, 1)?;
        assert!(calls.is_empty());
        assert!(out.contains("Invalid managed MCP lock") && out.contains(reason));
        assert_eq!(t.saved()?, saved);
    }
    Ok(())
}

#[test]
fn checkout_overlays_preserve_omitted_categories_and_merge_client_sets() -> io::Result<()> {
    let t = Sandbox::new()?;
    t.catalog(json!([]))?;
    let first = &t.home;
    let second = first.join("other");
    fs::create_dir_all(second.join("agents"))?;
    fs::copy(
        first.join("agents/layers.json"),
        second.join("agents/layers.json"),
    )?;
    let select = |root: &Path, client: &str| {
        fs::write(root.join("agents/local.json"),json!({"mcps":[{"name":"machine","url":"https://example.org/mcp","harnesses":[client]}]}).to_string())
    };
    select(first, "claude")?;
    t.run(first, 0)?;
    fs::write(first.join("agents/local.json"), r#"{"skills":[]}"#)?;
    for repo in [first, &second] {
        assert!(t.run(repo, 0)?.0.is_empty());
        assert_eq!(
            t.saved()?["mcps"],
            json!([{"name":"machine","harnesses":["claude"]}])
        );
    }
    select(&second, "codex")?;
    t.run(&second, 0)?;
    assert_eq!(
        t.saved()?["mcps"],
        json!([{"name":"machine","harnesses":["claude","codex"]}])
    );
    for repo in [first, &second] {
        assert_eq!(
            t.saved()?["overlays"][repo.to_str().unwrap()],
            json!(["machine"])
        );
    }
    Ok(())
}

#[test]
fn personal_servers_and_paper_follow_profile_switches() -> io::Result<()> {
    let t = Sandbox::new()?;
    t.catalog(json!([]))?;
    let paper = t.home.join(".paper/bin/paper");
    fs::create_dir_all(paper.parent().unwrap())?;
    fs::write(&paper, "")?;
    let profile = |name: &str| -> io::Result<String> {
        fs::write(t.home.join(".config/dotfiles/profile"), format!("{name}\n"))?;
        Ok(t.run(&t.home, 0)?.0)
    };
    assert!(profile("base")?.is_empty());
    let calls = profile("base personal")?;
    assert!(calls.contains("claude mcp add -t http -s user personal https://example.org/mcp"));
    assert!(!calls.contains("codex mcp get personal"));
    assert!(calls.contains(&format!(
        "claude mcp add -s user paper -- {} mcp",
        paper.display()
    )));
    assert!(calls.contains(&format!("codex mcp add paper -- {} mcp", paper.display())));
    assert_eq!(
        profile("devbox personal")?,
        "claude mcp get personal\nclaude mcp get paper\ncodex mcp get paper\n"
    );
    let calls = profile("devbox")?;
    assert!(calls.contains("claude mcp remove -s user paper"));
    assert!(calls.contains("codex mcp remove paper"));
    assert_eq!(t.saved()?["mcps"], json!([]));
    Ok(())
}
