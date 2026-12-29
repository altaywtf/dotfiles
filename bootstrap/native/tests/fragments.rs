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

mod codex {
    use super::*;
    use std::{env, io, os::unix::fs::symlink, path::PathBuf, process::Command};

    struct Home {
        _owner: tempfile::TempDir,
        home: PathBuf,
        root: PathBuf,
        config: PathBuf,
    }

    impl Home {
        fn new(contents: &str) -> io::Result<Self> {
            let tmp = tempfile::tempdir()?;
            let home = tmp.path().canonicalize()?;
            let root = home.join(".codex");
            let config = root.join("config.toml");
            fs::create_dir_all(&root)?;
            fs::write(&config, contents)?;
            fs::create_dir_all(home.join(".config/dotfiles"))?;
            Ok(Self {
                _owner: tmp,
                home,
                root,
                config,
            })
        }
        fn command(&self, program: &str) -> Command {
            let mut cmd = Command::new(program);
            cmd.env_clear()
                .env("PATH", env::var_os("PATH").unwrap_or_default())
                .env("HOME", &self.home)
                .env("CODEX_HOME", &self.root)
                .current_dir(&self.home);
            cmd
        }
        fn run(&self, success: bool) -> io::Result<String> {
            let result = self
                .command(env!("CARGO_BIN_EXE_dotfiles"))
                .arg("configure-codex")
                .output()?;
            let error = String::from_utf8_lossy(&result.stderr).into_owned();
            assert_eq!(result.status.success(), success, "{error}");
            if success {
                fs::read_to_string(&self.config)
            } else {
                Ok(error)
            }
        }
    }

    fn defaults(text: &str) {
        let doc: toml::Value = toml::from_str(text).unwrap();
        assert_eq!(doc["model"].as_str(), Some("gpt-6.3-astra"));
        assert_eq!(doc["model_reasoning_effort"].as_str(), Some("medium"));
        assert_eq!(doc["approval_policy"].as_str(), Some("on-request"));
        assert_eq!(doc["approvals_reviewer"].as_str(), Some("auto_review"));
        assert_eq!(doc["default_permissions"].as_str(), Some(":workspace"));
        for key in ["forced_login_method", "sandbox_mode", "service_tier"] {
            assert!(doc.get(key).is_none(), "{key}");
        }
        for table in ["analytics", "feedback"] {
            assert_eq!(doc[table]["enabled"].as_bool(), Some(false));
        }
        assert_eq!(doc["otel"]["metrics_exporter"].as_str(), Some("none"));
        assert_eq!(
            doc["shell_environment_policy"]["inherit"].as_str(),
            Some("core")
        );
        let features = &doc["features"];
        assert_eq!(features["goals"].as_bool(), Some(true));
        assert_eq!(features["memories"].as_bool(), Some(false));
        assert!(features.get("fast_mode").is_none());
        assert_eq!(
            features["context_management"]["experimental_mode"].as_bool(),
            Some(true)
        );
        for key in ["min_wait_timeout_ms", "default_wait_timeout_ms"] {
            assert_eq!(features["multi_agent_v2"][key].as_integer(), Some(120000));
        }
    }

    #[test]
    fn codex_home_selects_the_worktree_root() -> io::Result<()> {
        for directory in [".codex", "custom"] {
            let mut t = Home::new("")?;
            t.root = t.home.join(directory);
            let binary = t.home.join("fixture");
            fs::write(
                &binary,
                r#"#!/bin/sh
set -eu
read -r initialize
echo '{"id":0,"result":{}}'
read -r initialized
read -r query
echo '{"id":2,"result":{"layers":[]}}'
read -r request
printf '%s\n' "$request" > "$HOME/request.json"
echo '' > "$CODEX_HOME/config.toml"
echo '{"id":1,"result":{}}'
"#,
            )?;
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o700))?;
            for path in [
                "projects/main/.git",
                ".worktrees/main/.git",
                ".codex/worktrees/main/.git",
                "custom/worktrees/main/.git",
            ] {
                fs::create_dir_all(t.home.join(path))?;
            }
            let mut cmd = t.command(env!("CARGO_BIN_EXE_dotfiles"));
            if directory == ".codex" {
                cmd.env_remove("CODEX_HOME");
            }
            let result = cmd
                .arg("configure-codex")
                .env("CODEX_BIN", &binary)
                .output()?;
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            let request: serde_json::Value =
                serde_json::from_slice(&fs::read(t.home.join("request.json"))?)?;
            let params = &request["params"];
            assert_eq!(
                params["filePath"],
                serde_json::json!(t.root.join("config.toml"))
            );
            let keys = params["edits"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["keyPath"].as_str().unwrap())
                .filter(|key| key.starts_with("projects."))
                .collect::<Vec<_>>();
            assert_eq!(
                keys,
                [
                    t.home.join("projects"),
                    t.home.join(".worktrees"),
                    t.root.join("worktrees")
                ]
                .map(|dir| format!("projects.\"{}/main\".trust_level", dir.display()))
            );
        }
        Ok(())
    }

    #[test]
    fn invalid_local_settings_stop_before_launch() -> io::Result<()> {
        let t = Home::new("")?;
        fs::write(
            t.home.join(".config/dotfiles/codex.json"),
            r#"{"model":{"nested":1}}"#,
        )?;
        assert!(t.run(false)?.contains("codex.json must be a JSON object"));
        assert_eq!(fs::read_to_string(t.config)?, "");
        Ok(())
    }

    #[test]
    #[ignore = "requires the pinned Codex app-server on PATH"]
    fn installed_codex_reconciles_defaults_without_changing_unrelated_settings() -> io::Result<()> {
        let t = Home::new(
            "forced_login_method = \"chatgpt\"\nservice_tier = \"default\"\n# keep this comment\napproval_policy = \"never\"\napprovals_reviewer = \"user\"\ndefault_permissions = \":danger-full-access\"\nsandbox_mode = \"danger-full-access\"\n\n[features]\nfast_mode = false\n\n[mcp_servers.fixture]\ncommand = \"example\"\n",
        )?;
        fs::set_permissions(&t.config, fs::Permissions::from_mode(0o644))?;
        let text = t.run(true)?;
        defaults(&text);
        assert!(text.contains("# keep this comment"));
        assert!(text.contains("[mcp_servers.fixture]\ncommand = \"example\""));
        assert_eq!(fs::metadata(&t.config)?.permissions().mode() & 0o777, 0o600);
        assert_eq!(t.run(true)?, text);
        fs::write(&t.config, "model = [\n")?;
        t.run(false)?;
        assert_eq!(fs::read_to_string(t.config)?, "model = [\n");
        Ok(())
    }

    #[test]
    #[ignore = "requires the pinned Codex app-server on PATH"]
    fn installed_codex_reconciles_worktrees_and_ignores_linked_children() -> io::Result<()> {
        let t = Home::new("")?;
        let sources = t.home.join("sources");
        let projects = t.home.join("projects");
        let worktree = t.root.join("worktrees/lane");
        fs::create_dir_all(sources.join("owner/repo/.git"))?;
        symlink(&sources, &projects)?;
        symlink(sources.join("owner/repo"), sources.join("alias"))?;
        fs::create_dir_all(&worktree)?;
        fs::write(worktree.join(".git"), "gitdir: elsewhere\n")?;
        fs::create_dir(t.root.join("sessions"))?;
        fs::set_permissions(t.root.join("sessions"), fs::Permissions::from_mode(0o755))?;
        let kept = format!(
            "[projects.\"{}\"]\ntrust_level = \"trusted\"\n",
            t.home.display()
        );
        fs::write(
            &t.config,
            format!(
                "service_tier = \"fast\"\n[features]\nfast_mode = true\n{kept}\n[projects.\"{}/owner/gone\"]\ntrust_level = \"trusted\"\n",
                projects.display()
            ),
        )?;
        let text = t.run(true)?;
        defaults(&text);
        assert!(text.contains(&kept));
        for path in [projects.join("owner/repo"), worktree] {
            assert!(text.contains(&format!(
                "[projects.\"{}\"]\ntrust_level = \"trusted\"\n",
                path.display()
            )));
        }
        assert!(!text.contains("owner/gone") && !text.contains("projects/alias"));
        assert_eq!(
            fs::metadata(t.root.join("sessions"))?.permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(t.run(true)?, text);
        Ok(())
    }

    #[test]
    #[ignore = "requires the pinned Codex app-server on PATH"]
    fn installed_codex_respects_local_overrides_and_tightens_state() -> io::Result<()> {
        let t = Home::new("")?;
        let local = t.home.join(".config/dotfiles/codex.json");
        symlink("missing", &local)?;
        fs::set_permissions(&t.root, fs::Permissions::from_mode(0o775))?;
        fs::set_permissions(&t.config, fs::Permissions::from_mode(0o664))?;
        defaults(&t.run(true)?);
        assert_eq!(fs::metadata(&t.root)?.permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&t.config)?.permissions().mode() & 0o777, 0o600);
        fs::remove_file(&local)?;
        fs::write(
            &local,
            r#"{"model":"openai/gpt-6.1-sol","model_provider":"gateway"}"#,
        )?;
        let doc: toml::Value = toml::from_str(&t.run(true)?).unwrap();
        assert_eq!(doc["model"].as_str(), Some("openai/gpt-6.1-sol"));
        assert_eq!(doc["model_provider"].as_str(), Some("gateway"));
        assert_eq!(doc["model_reasoning_effort"].as_str(), Some("medium"));
        Ok(())
    }
}

#[test]
fn unsafe_fragment_diagnostics_explain_the_rejected_target() -> std::io::Result<()> {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let config = home.join(".config/dotfiles");
    fs::create_dir_all(&config)?;
    let link = config.join("claude-settings.json");
    let reject = |reason: &str| {
        let error = begin(home, &["plan", "apply"])
            .prepare_fragments()
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("local agent fragment {reason}: {}", link.display())
        );
        assert!(!config.join("profile").exists());
    };
    for mode in [0o660, 0o602] {
        fs::write(&link, "private-value")?;
        fs::set_permissions(&link, fs::Permissions::from_mode(mode))?;
        reject("must not grant group or other write access");
        assert_eq!(fs::metadata(&link)?.permissions().mode() & 0o777, mode);
        fs::remove_file(&link)?;
    }
    for (target, reason) in [
        (home.join("missing"), "link is broken"),
        (home.to_owned(), "must resolve to a regular file"),
    ] {
        symlink(target, &link)?;
        reject(reason);
        fs::remove_file(&link)?;
    }
    if !rustix::process::getuid().is_root() {
        symlink("/usr/bin/true", &link)?;
        reject("must be owned by the current user");
    }
    Ok(())
}
