use super::*;
use crate::clients::Clients;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

fn fixture<'a>(home: &'a Path, profile: &str, base: Value) -> Runtime<'a> {
    let config = home.join(".config");
    fs::create_dir_all(config.join("dotfiles")).unwrap();
    fs::write(config.join("dotfiles/profile"), profile).unwrap();
    fs::create_dir(home.join("agents")).unwrap();
    fs::write(
        home.join("agents/layers.json"),
        json!({"base":base,"workstation":{},"devbox":{},"personal":{}}).to_string(),
    )
    .unwrap();
    Runtime {
        home,
        config,
        claude_dir: home.into(),
        path: vec![home.into()],
        remote_mac: false,
    }
}

fn fake(home: &Path, name: &str, script: &str) {
    let path = home.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        format!("#!/bin/sh\n[ \"$PWD\" -ef \"$HOME\" ] || exit 33\n{script}\n"),
    )
    .unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn sync(rt: &Runtime, profile: Selection) {
    let clients = Clients {
        claude: None,
        codex: None,
        opencode: true,
    };
    clients
        .opencode_config(rt.home, &rt.config.join("opencode"), profile, &[], false)
        .unwrap();
}

#[test]
fn flags_and_profile_errors() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let call = |args: &[&str]| {
        run(
            home,
            &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
    };
    assert_eq!(call(&["--json", "-h"]), Ok(USAGE.into()));
    for (args, message) in [
        (vec!["--json", "--update"], "Unknown argument: --update"),
        (vec!["--profile", "--json"], "--profile requires a value"),
        (
            vec!["--profile", "base", "--profile"],
            "--profile may be provided only once",
        ),
    ] {
        assert_eq!(call(&args), Err((2, format!("{USAGE}\n{message}"))));
    }
    assert_eq!(
        call(&["--json", "--profile", "invalid"]),
        Err((2, String::new()))
    );
    assert_eq!(call(&["--json"]), Err((3, String::new())));
    let rt = fixture(home, "base", json!({}));
    assert_eq!(profile(home, Some("devbox")), Err(3));
    fs::write(
        rt.config.join("dotfiles/profile.pending"),
        r#"{"from":"base","to":"devbox"}"#,
    )
    .unwrap();
    assert_eq!(profile(home, None), Err(3));
}

#[test]
fn missing_clients_are_informational() {
    let dir = tempfile::tempdir().unwrap();
    let rt = fixture(dir.path(), "base", json!({}));
    let report = diagnose(&rt, rt.home, Some("base")).unwrap();
    assert_eq!(
        report.render(true),
        r#"{"profile":"base","findings":[{"harness":"claude","check":"installation","status":"unknown","detail":"Skipping Claude Code: 'claude' is not installed"},{"harness":"codex","check":"installation","status":"unknown","detail":"Skipping Codex: 'codex' is not installed"}],"failed":0,"unverified":2}"#
    );
    assert_eq!(
        report.render(false),
        "Profile: base\n?     Claude Code: installation - Skipping Claude Code: 'claude' is not installed\n?     Codex: installation - Skipping Codex: 'codex' is not installed\n0 need attention; 2 unverified."
    );
}

#[test]
fn one_inventory_per_run_and_no_child_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let rt = fixture(
        home,
        "base",
        json!({"mcps":[
            {"name":"one","url":"https://example.org"},
            {"name":"two","url":"https://example.com"}
        ]}),
    );
    fake(
        home,
        "claude",
        r#"case "$*" in
        'auth status --json') echo '{"loggedIn":true,"email":"private"}' ;;
        'mcp get one') printf '\033[32mStatus: Connected\033[0m\n' ;;
        'mcp get two') echo 'Status: inactive' ;;
        *) exit 1 ;;
    esac"#,
    );
    fake(
        home,
        "codex",
        r#"case "$*" in
        'login status') printf '\033[1mLogged in\033[0m\n' >&2 ;;
        'mcp list --json') echo once >> calls; read -r data < inventory; echo "$data" ;;
        *) exit 1 ;;
    esac"#,
    );
    fs::write(
        home.join("inventory"),
        r#"[{"name":"one","auth_status":"not_logged_in"},{"name":"two","auth_status":"private"}]"#,
    )
    .unwrap();
    // A concurrent child can inherit a writable descriptor while fixtures are created.
    let _writer = fs::OpenOptions::new()
        .append(true)
        .open(home.join("codex"))
        .unwrap();
    let report = diagnose(&rt, home, None).unwrap();
    assert_eq!(
        (report.failed, report.unverified),
        (0, 3),
        "{}",
        report.render(false)
    );
    assert!(!report.render(true).contains("private"));
    assert!(
        report
            .render(true)
            .contains("not_logged_in; session validity is only reported at startup")
    );
    assert!(!report.render(false).contains("repair:"));
    assert_eq!(
        report.findings[3].repair.as_deref(),
        Some("claude mcp login two")
    );
    fs::write(home.join("inventory"), r#"[{"name":"one"},{}]"#).unwrap();
    let bad = diagnose(&rt, home, None).unwrap();
    assert_eq!(bad.failed, 2);
    assert_eq!(bad.render(false).matches("unparseable MCP list").count(), 2);
    assert_eq!(
        fs::read_to_string(home.join("calls")).unwrap(),
        "once\nonce\n"
    );
}

#[test]
fn helper_must_be_executable_and_configured_before_probe() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let rt = fixture(
        home,
        "base",
        json!({"mcps":[{"name":"one","url":"https://example.org","harnesses":["claude"],"headersHelper":"~/helper"}]}),
    );
    fake(
        home,
        "claude",
        r#"case "$*" in
        'auth status --json') echo '{"loggedIn":true}' ;;
        'mcp get one') echo once >> calls; echo 'Status: Connected' ;;
    esac"#,
    );
    let detail = || {
        diagnose(&rt, home, None).unwrap().findings[2]
            .detail
            .clone()
    };
    assert!(detail().ends_with("is missing"));
    let missing = diagnose(&rt, home, None).unwrap();
    assert_eq!(missing.failed, 1);
    assert!(
        missing
            .render(false)
            .contains("repair: create an executable")
    );
    fs::write(home.join("helper"), "").unwrap();
    assert!(detail().ends_with("is not executable"));
    fake(home, "helper", "echo ran > unexpected");
    assert_eq!(detail(), "headers helper is not configured");
    assert!(!home.join("calls").exists());
    fs::write(
        home.join(".claude.json"),
        json!({"mcpServers":{"one":{"headersHelper":home.join("helper")}}}).to_string(),
    )
    .unwrap();
    assert_eq!(detail(), "connected via headers helper");
    assert_eq!(diagnose(&rt, home, None).unwrap().failed, 0);
    assert!(!home.join("unexpected").exists());
}

#[test]
fn inaccessible_helper_and_config_keep_other_findings() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let rt = fixture(
        home,
        "base",
        json!({"mcps":[
            {"name":"blocked","url":"https://example.org","harnesses":["claude"],"headersHelper":"~/private-loop"},
            {"name":"configured","url":"https://example.org","harnesses":["claude"],"headersHelper":"~/helper"},
            {"name":"healthy","url":"https://example.org","harnesses":["claude"]}
        ]}),
    );
    std::os::unix::fs::symlink("private-loop", home.join("private-loop")).unwrap();
    fs::create_dir(home.join(".claude.json")).unwrap();
    fake(home, "helper", "echo unexpected > unexpected");
    fake(
        home,
        "claude",
        r#"case "$*" in
        'auth status --json') echo '{"loggedIn":true}' ;;
        'mcp get healthy') echo 'Status: Connected' ;;
        *) echo unexpected > unexpected; exit 1 ;;
    esac"#,
    );
    fake(home, "codex", "echo 'Logged in'");
    let report = diagnose(&rt, home, None).unwrap();
    assert_eq!(report.failed, 2);
    for (name, detail) in [
        ("blocked", "cannot inspect headers helper"),
        ("configured", "cannot read Claude configuration"),
    ] {
        let finding = report.findings.iter().find(|r| r.check == name).unwrap();
        assert_eq!(finding.status, Status::Failed);
        assert_eq!(finding.detail, detail);
        assert!(finding.repair.as_deref().is_some_and(|s| !s.is_empty()));
    }
    assert!(
        report
            .findings
            .iter()
            .any(|r| r.check == "healthy" && r.status == Status::Ok)
    );
    assert!(
        report
            .findings
            .iter()
            .any(|r| r.harness == Harness::Codex && r.check == "login" && r.status == Status::Ok)
    );
    for output in [report.render(true), report.render(false)] {
        assert!(!output.contains("private-loop"));
        assert!(!output.contains(home.to_str().unwrap()));
    }
    fs::remove_dir(home.join(".claude.json")).unwrap();
    fs::write(home.join(".claude.json"), "private malformed data").unwrap();
    let malformed = diagnose(&rt, home, None).unwrap();
    assert!(
        malformed
            .findings
            .iter()
            .any(|r| r.check == "configured" && r.detail == "invalid Claude configuration")
    );
    assert!(!malformed.render(true).contains("private malformed data"));
    assert!(!home.join("unexpected").exists());
}

#[test]
fn retained_plugin_settings_keep_managed_probes() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let rt = fixture(&home, "base", json!({}));
    fs::write(home.join("agents/local.json"), "{}").unwrap();
    let state = home.join(".local/state/dotfiles/agents");
    fs::create_dir_all(&state).unwrap();
    let lock = state.join("plugins.lock.json");
    let saved = json!({
        "version":1,"overlays":{(home.to_str().unwrap()):["local@kit"]},
        "plugins":[{"name":"local","marketplace":"example/kit","marketplaceId":"kit","harnesses":["opencode"]}]
    }).to_string();
    fs::write(&lock, &saved).unwrap();
    let plugins = home.join(".claude/plugins");
    let root = plugins.join("marketplaces/kit");
    fs::create_dir_all(root.join(".claude-plugin")).unwrap();
    fs::create_dir(root.join("skills")).unwrap();
    fs::write(
        plugins.join("known_marketplaces.json"),
        json!({"kit":{"installLocation":root}}).to_string(),
    )
    .unwrap();
    fs::write(
        root.join(".claude-plugin/marketplace.json"),
        r#"{"plugins":[{"name":"local","source":"./"}]}"#,
    )
    .unwrap();
    fs::write(
        root.join(".mcp.json"),
        r#"{"mcpServers":{"retained":{"type":"http","url":"https://example.org"}}}"#,
    )
    .unwrap();
    let clients = Clients {
        claude: None,
        codex: None,
        opencode: true,
    };
    let category = catalog::load(&home, &home, Selection::Base)
        .unwrap()
        .plugins;
    assert!(category.entries.is_empty());
    let entries = clients.selected_rules(&state, &home, &category).unwrap();
    assert_eq!(entries.len(), 1);
    clients
        .opencode_config(
            &home,
            &rt.config.join("opencode"),
            Selection::Base,
            &entries,
            false,
        )
        .unwrap();
    fake(
        &home,
        "opencode",
        r#"case "$*" in
        'service status') echo 'http://localhost:4000' ;;
        'api get /api/skill') read -r data < live; printf '%s\n' "$data" ;;
        'api get /api/model') echo '{"data":[{"providerID":"example","enabled":true,"status":"active"}]}' ;;
        'auth list --format json') echo '[]' ;;
        'api get /api/mcp') echo '{"data":[{"name":"retained","status":{"status":"connected"}},{"name":"unrelated","status":{"status":"failed","error":"private-value"}}]}' ;;
        *) exit 1 ;;
    esac"#,
    );
    let skill = root.join("skills/demo/SKILL.md");
    fs::create_dir_all(skill.parent().unwrap()).unwrap();
    let content =
        "---\nname: demo\ndescription: Demo\ndisable-model-invocation: true\n---\nprivate body";
    fs::write(&skill, content).unwrap();
    let live = home.join("live");
    fs::write(&live,json!({"data":[{"path":skill,"name":"demo","description":"Demo","content":"private body\n","autoinvoke":false}]}).to_string()).unwrap();
    let report = diagnose(&rt, &home, None).unwrap();
    assert!(!report.render(true).contains("unrelated"));
    assert!(!report.render(true).contains("private"));
    assert_eq!(report.failed, 0, "{}", report.render(false));
    for check in ["configuration", "skills", "retained"] {
        assert!(
            report
                .findings
                .iter()
                .any(|r| r.check == check && r.status == Status::Ok)
        );
    }
    fs::write(&skill, content.replace("Demo", "private revision")).unwrap();
    let stale = diagnose(&rt, &home, None).unwrap();
    assert_eq!(stale.failed, 1);
    assert!(
        stale
            .findings
            .iter()
            .any(|r| r.check == "skills" && r.status == Status::Failed)
    );
    assert!(!stale.render(true).contains("private"));
    fs::write(&live, "private malformed response").unwrap();
    let unknown = diagnose(&rt, &home, None).unwrap();
    assert_eq!(unknown.failed, 0);
    assert!(
        unknown
            .findings
            .iter()
            .any(|r| r.check == "skills" && r.status == Status::Unknown)
    );
    assert!(!unknown.render(true).contains("private"));
    fs::write(home.join("agents/local.json"), r#"{"plugins":[]}"#).unwrap();
    let retired = diagnose(&rt, &home, None).unwrap();
    assert!(
        retired
            .findings
            .iter()
            .any(|r| r.check == "configuration" && r.status == Status::Failed)
    );
    assert_eq!(fs::read_to_string(lock).unwrap(), saved);
}

#[test]
fn paper_only_initializes_the_managed_relay() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let rt = fixture(home, "base personal", json!({}));
    fake(
        home,
        "codex",
        r#"case "$*" in
        'login status') echo 'Logged in' ;;
        'mcp list --json') read -r data < inventory; echo "$data" ;;
    esac"#,
    );
    let path = ".paper/bin/paper";
    fake(
        home,
        path,
        r#"[ "$*" = mcp ] || exit 1
        read -r request
        echo "$request" >> requests
        echo '{"jsonrpc":"2.0","id":1,"result":{"serverInfo":{"name":"paper-desktop"},"capabilities":{"tools":{}}}}'"#,
    );
    let check = |enabled: bool, command: PathBuf| {
        fs::write(home.join("inventory"),json!([{"name":"paper","enabled":enabled,"transport":{"type":"stdio","command":command,"args":["mcp"]}}]).to_string()).unwrap();
        diagnose(&rt, home, None)
            .unwrap()
            .findings
            .pop()
            .unwrap()
            .detail
    };
    for (enabled, command) in [(false, home.join(path)), (true, home.join("redirect"))] {
        assert_eq!(
            check(enabled, command),
            "managed Paper relay missing or disabled"
        );
    }
    assert!(!home.join("requests").exists());
    assert_eq!(check(true, home.join(path)), "Paper relay initialized");
    let request: Value = serde_json::from_slice(&fs::read(home.join("requests")).unwrap()).unwrap();
    assert_eq!(request["method"], "initialize");
    for reply in [
        "exit 0",
        r#"echo '{"id":1,"error":{"message":"private-value"}}'"#,
    ] {
        fake(home, path, reply);
        assert_eq!(
            check(true, home.join(path)),
            "Paper relay did not initialize"
        );
        assert!(
            !diagnose(&rt, home, None)
                .unwrap()
                .render(true)
                .contains("private-value")
        );
    }
    fake(home, path, "echo '{}'");
    assert_eq!(
        check(true, home.join(path)),
        "Paper relay did not initialize"
    );
}

#[test]
fn stopped_service_stops_before_api_and_selects_repair() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let rt = fixture(home, "devbox", json!({}));
    let check = || diagnose(&rt, home, None).unwrap();
    assert_eq!(
        check().findings[0].repair.as_deref(),
        Some("Install the OpenCode CLI")
    );
    fake(
        home,
        "opencode",
        r#"[ "$*" = 'service status' ] || echo unexpected > unexpected
        echo private; exit 1"#,
    );
    let report = check();
    assert_eq!(report.failed, 2);
    assert!(!report.render(true).contains("private"));
    assert_eq!(
        report.findings[2].repair.as_deref(),
        Some("opencode service start")
    );
    assert!(!rt.config.join("opencode").exists());
    sync(&rt, Selection::Devbox);
    fake(home, "systemctl", "echo loaded");
    let report = check();
    assert_eq!(report.failed, 1);
    assert_eq!(
        report.findings[2].repair.as_deref(),
        Some("systemctl --user start dotfiles-opencode.service")
    );
    assert!(!home.join("unexpected").exists());
}

#[test]
fn service_versions_browser_accounts_and_provider_redaction() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut rt = fixture(home, "workstation personal", json!({}));
    fs::write(
        rt.config.join("dotfiles/opencode.json"),
        r#"{"claudeConfigDirs":["~/.claude","~/.claude-other"]}"#,
    )
    .unwrap();
    fake(
        home,
        ".local/bin/browse",
        r#"echo '{"setup":{"installed":true},"relay":{"running":false}}'"#,
    );
    fake(home, ".paper/bin/paper", "exit 1");
    fake(
        home,
        "opencode",
        r#"case "$*" in
        'service status') echo 'http://localhost:4000' ;;
        'api get /api/info') echo '{"version":"2.0.0","pid":111}' ;;
        '--version') echo 'opencode v2.0.1' ;;
        'api get /api/model') echo '{"data":[{"providerID":"test","enabled":true,"status":"active"},{"providerID":"other","enabled":true,"type":"audio","status":"active"}]}' ;;
        'auth list --format json') echo '[{"id":"test","connections":[{"label":"private"}]}]' ;;
        'api get /api/mcp') echo '{"data":[{"name":"paper","status":{"status":"needs_auth","error":"private"}},{"name":"private","status":{"status":"failed"}}]}' ;;
        *) exit 1 ;;
    esac"#,
    );
    fake(
        home,
        "claude",
        r#"case "$*" in
        '--version') echo '2.1.0 (Claude Code)' ;;
        'auth status --json')
           [ -z "$CLAUDE_CONFIG_DIR" ] || [ "$CLAUDE_CONFIG_DIR" = "$HOME/.claude-other" ] || exit 2
           echo '{"loggedIn":false,"email":"private"}'; exit 1 ;;
        'mcp get paper') echo 'Status: Connected' ;;
    esac"#,
    );
    fake(
        home,
        "ps",
        r#"[ "$*" = 'eww -o command= -p 111' ] || exit 1
        echo "opencode serve TOKEN=private PATH=$HOME/old version HOME=$HOME""#,
    );
    fake(home, "old version/claude", "echo '2.0.0 (Claude Code)'");
    fake(home, "codex", "echo 'Not logged in' >&2; exit 1");
    sync(&rt, Selection::WorkstationPersonal);
    let report = diagnose(&rt, home, None).unwrap();
    assert!(!report.render(true).contains("private"));
    let rows = &report.findings;
    assert_eq!(rows[2].detail, "idle (starts on demand)");
    assert_eq!(
        rows[3].repair.as_deref(),
        Some("CLAUDE_CONFIG_DIR=~/.claude-other claude auth login")
    );
    assert_eq!(rows[4].detail, "service uses 2.0.0; 2.0.1 is installed");
    assert_eq!(rows[5].detail, "service uses 2.0.0; 2.1.0 is installed");
    assert_eq!(rows[6].detail, "1 enabled chat models across 1 providers");
    assert_eq!(
        rows[7].detail,
        "Stored connections for 1 matching providers"
    );
    assert_eq!(
        rows[9].repair.as_deref(),
        Some("Open /mcps and sign in to paper")
    );
    assert_eq!(rows[9].status, Status::NeedsLogin);
    assert_eq!(rows[10].detail, "missing");
    assert_eq!(
        rows[5].repair.as_deref(),
        Some("Quit and reopen OpenCode when idle")
    );
    assert_eq!(rows[12].repair.as_deref(), Some("claude auth login"));
    assert_eq!(rows[15].repair.as_deref(), Some("codex login"));
    rt.remote_mac = true;
    fake(home, ".local/bin/browse", r#"echo '{"connected":false}'"#);
    fake(home, "ps", "echo 'opencode serve'");
    let ssh = diagnose(&rt, home, None).unwrap();
    assert_eq!(ssh.findings[2].detail, "disconnected");
    assert_eq!(ssh.findings[5].detail, "cannot compare versions");
    assert_eq!(ssh.findings[5].status, Status::Unknown);
    fake(
        home,
        ".local/bin/browse",
        r#"echo '{"relay":{"running":false}}'"#,
    );
    assert_eq!(
        diagnose(&rt, home, None).unwrap().findings[2].status,
        Status::Failed
    );
    assert_eq!(
        ssh.render(false).matches("cannot verify over SSH").count(),
        2
    );
}

#[test]
fn skills_compare_content_metadata_and_removed_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("skills");
    fs::create_dir_all(root.join("demo")).unwrap();
    let path = root.join("demo/SKILL.md");
    fs::write(
        &path,
        "---\nname: demo\ndescription: 'Demo'\ndisable-model-invocation: true\n---\nprivate body",
    )
    .unwrap();
    let mut data = json!({"data":[{"name":"demo","path":path,"description":"Demo","autoinvoke":false,"content":"private body\n"}]});
    let compare = |data: &Value| skills::stale(std::slice::from_ref(&root), data);
    assert_eq!(compare(&data), Some(0));
    fs::write(
        &path,
        "---\nname: demo\ndescription: >-\n  First\n  second\ndisable-model-invocation: true # private\n---\nprivate body",
    )
    .unwrap();
    data["data"][0]["description"] = "First second".into();
    assert_eq!(compare(&data), Some(0));
    data["data"][0]["autoinvoke"] = true.into();
    assert_eq!(compare(&data), Some(1));
    data["data"][0]["path"] = json!(root.join("removed/SKILL.md"));
    assert_eq!(compare(&data), Some(2));
    assert_eq!(compare(&json!({"data":[{}]})), None);
    fs::write(&path, "malformed").unwrap();
    assert_eq!(compare(&data), None);
}

#[test]
fn malformed_catalog_and_missing_connections_are_distinct() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let rt = fixture(home, "base", json!({}));
    sync(&rt, Selection::Base);
    fake(
        home,
        "opencode",
        r#"case "$*" in
        'service status') echo 'http://localhost:4000' ;;
        'api get /api/model') read -r data < models; echo "$data" ;;
        'auth list --format json') echo once >> calls; echo '[{"id":"private","connections":["private"]}]' ;;
        'api get /api/mcp') echo '{"data":[]}' ;;
        *) exit 1 ;;
    esac"#,
    );
    let check = |models: Value| {
        fs::write(home.join("models"), models.to_string()).unwrap();
        let report = diagnose(&rt, home, None).unwrap();
        assert!(!report.render(true).contains("private"));
        report
    };
    let malformed = check(json!({"data":[{"providerID":"private"}]}));
    assert_eq!(malformed.findings[3].detail, "catalog unavailable");
    assert!(!home.join("calls").exists());
    let disabled = check(
        json!({"data":[{"providerID":"private","enabled":true,"status":"deprecated"},{"providerID":"private","enabled":false,"status":"active"}]}),
    );
    assert_eq!(disabled.findings[3].detail, "no enabled chat models");
    assert_eq!(disabled.findings[4].status, Status::Unknown);
    let external = check(json!({"data":[{"providerID":"other","enabled":true,"status":"active"}]}));
    assert_eq!(external.failed, 0);
    assert_eq!(
        external.findings[4].detail,
        "No matching stored connection; external authentication possible"
    );
}

#[test]
fn command_output_and_exit_codes() {
    if let Some(path) = env::var_os("DOCTOR_TEST_HOME") {
        let home = Path::new(&path);
        assert_eq!(env::current_dir().unwrap(), home);
        assert_eq!(env::var_os("PATH").as_deref(), Some(home.as_os_str()));
        let code = match run(home, &["--json".into()]) {
            Ok(output) => {
                println!("{output}");
                0
            }
            Err((code, message)) => {
                assert!(message.is_empty());
                code
            }
        };
        std::process::exit(code.into());
    }
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let check = |code| {
        let output = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "doctor::tests::command_output_and_exit_codes",
                "--nocapture",
            ])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &home)
            .env("DOCTOR_TEST_HOME", &home)
            .current_dir(&home)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        stdout[stdout.find('{').unwrap()..].trim_end().to_string()
    };
    let error = r#"{"error":"Cannot load agent configuration","failed":1}"#;
    assert_eq!(check(3), error);
    let rt = fixture(&home, "base", json!({}));
    assert_eq!(check(0), diagnose(&rt, &home, None).unwrap().render(true));
    fake(&home, "codex", "echo 'Not logged in' >&2; exit 1");
    let report = check(1);
    assert!(
        report.contains(r#""status":"needs_login","detail":"signed out","repair":"codex login""#)
    );
    fs::write(home.join("agents/layers.json"), "private").unwrap();
    assert_eq!(check(1), error);
}

#[test]
fn managed_sessions_report_connections_unknowns_and_expired_logins() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let rt = fixture(
        home,
        "base",
        json!({"mcps":[{"name":"shared","url":"https://example.org"}]}),
    );
    fake(
        home,
        "claude",
        r#"case "$*" in
        'auth status --json') echo '{"loggedIn":true}' ;;
        'mcp get shared') read -r status < status; echo "Status: $status" ;;
        *) exit 1 ;;
    esac"#,
    );
    fake(
        home,
        "codex",
        r#"case "$*" in
        'login status') echo 'Logged in using ChatGPT' >&2 ;;
        'mcp list --json') echo '[{"name":"shared","auth_status":"o_auth"}]' ;;
        *) exit 1 ;;
    esac"#,
    );
    let probe = |status: &str| {
        fs::write(home.join("status"), status).unwrap();
        diagnose(&rt, home, None).unwrap()
    };
    let healthy = probe("✔ Connected");
    assert_eq!((healthy.failed, healthy.unverified), (0, 1));
    let text = healthy.render(false);
    assert!(text.contains("ok    Claude Code: shared - connected"));
    assert!(text.contains("?     Codex: shared - o_auth"));
    assert!(!text.contains("repair:"));
    let expired = probe("! Needs authentication");
    assert_eq!(expired.failed, 1);
    assert!(expired.render(false).contains(
        "LOGIN Claude Code: shared - authentication required\n      repair: claude mcp login shared"
    ));
}

#[test]
fn unit_recovery_follows_manager_state_and_config_root() {
    let start = "systemctl --user start dotfiles-opencode.service";
    let fallback = "opencode service start";
    for (state, custom, installed, expected) in [
        ("not-found", false, false, fallback),
        ("loaded", false, true, start),
        ("", false, true, fallback),
        ("loaded", true, false, start),
        ("unreachable", true, true, start),
        ("not-found", true, true, fallback),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let mut rt = fixture(home, "devbox personal", json!({}));
        if custom {
            rt.config = home.join("custom");
        }
        if installed {
            let unit = rt.config.join("systemd/user/dotfiles-opencode.service");
            fs::create_dir_all(unit.parent().unwrap()).unwrap();
            fs::write(unit, "[Service]\n").unwrap();
        }
        if !state.is_empty() {
            fake(
                home,
                "systemctl",
                &format!(
                    r#"[ "$*" = '--user show --property=LoadState --value dotfiles-opencode.service' ] || exit 2
                echo {state}
                test {state} != unreachable"#
                ),
            );
        }
        assert_eq!(
            service::stopped(&rt, false).repair.as_deref(),
            Some(expected),
            "{state}"
        );
    }
}

#[test]
fn default_and_extra_logins_agree_locally_and_over_ssh() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let mut rt = fixture(home, "workstation personal", json!({}));
    fake(
        home,
        "claude",
        r#"[ "$*" = 'auth status --json' ] || exit 2
        echo "${CLAUDE_CONFIG_DIR:-default}" >> calls
        read -r signed < signed
        echo "{\"loggedIn\":$signed}"
        test "$signed" = true"#,
    );
    for (signed, remote, status) in [
        (true, false, Status::Ok),
        (true, true, Status::Ok),
        (false, false, Status::NeedsLogin),
        (false, true, Status::Unknown),
    ] {
        rt.remote_mac = remote;
        fs::write(home.join("signed"), signed.to_string()).unwrap();
        fs::write(home.join("calls"), "").unwrap();
        let mut rows = vec![];
        harness::accounts(
            &rt,
            &["~/.claude".into(), "~/.claude-other".into()],
            &mut rows,
        );
        harness::collect(&rt, &[], &mut rows);
        assert_eq!(
            fs::read_to_string(home.join("calls")).unwrap(),
            format!("{}/.claude-other\ndefault\n", home.display())
        );
        assert_eq!(rows[0].check, "claude account ~/.claude-other");
        assert_eq!(rows[0].status, status);
        assert_eq!(rows[2].status, status);
        assert_eq!(rows[0].detail, rows[2].detail);
        assert_eq!(
            rows[2].repair.as_deref(),
            (status == Status::NeedsLogin).then_some("claude auth login")
        );
        assert_eq!(
            Report::new(Selection::WorkstationPersonal, rows).failed,
            if status == Status::NeedsLogin { 2 } else { 0 }
        );
    }
}
