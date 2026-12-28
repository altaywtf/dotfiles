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
