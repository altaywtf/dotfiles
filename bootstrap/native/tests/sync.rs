use std::{fs, io, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn mcp_sync_retries_partial_profile_cleanup_without_guessing_ownership() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let bin = home.join("bin");
    let profile = home.join(".config/dotfiles/profile");
    let lock = home.join(".local/state/dotfiles/agents/mcps.lock.json");
    let log = home.join("calls");
    for dir in ["bin", "agents", ".config/dotfiles", ".codex"] {
        fs::create_dir_all(home.join(dir))?;
    }
    fs::write(
        home.join("agents/layers.json"),
        r#"{"base":{},"devbox":{"mcps":[{"name":"sample","url":"https://example.org/mcp"}]},"workstation":{},"personal":{}}"#,
    )?;
    let preserved = [
        (".config/dotfiles/codex.json", r#"{"model":"local"}"#),
        (".codex/auth.json", r#"{"fixture":"signed-in"}"#),
        (".codex/config.toml", "model = 'local'\n"),
        (
            ".claude.json",
            r#"{"mcpServers":{"other":{"command":"local"}}}"#,
        ),
    ];
    for (path, contents) in preserved {
        fs::write(home.join(path), contents)?;
    }
    for client in ["claude", "codex"] {
        let path = bin.join(client);
        fs::write(
            &path,
            r#"#!/bin/sh
set -eu
client=${0##*/}
file="$HOME/$client.sample"
echo "$client $*" >> "$HOME/calls"
case "$*" in
  'mcp get sample')
    if [ "$client" = codex ] && [ -f "$HOME/unknown" ]; then
      echo "Error: No MCP server named 'other' found." >&2
      exit 1
    fi
    if [ ! -f "$file" ]; then
      if [ "$client" = claude ]; then
        echo 'No MCP server named "sample".' >&2
      else
        echo "Error: No MCP server named 'sample' found." >&2
      fi
      exit 1
    fi
    if [ "$client" = claude ]; then echo 'URL: https://example.org/mcp'
    else echo 'url: https://example.org/mcp'; fi ;;
  'mcp add -t http -s user sample https://example.org/mcp'|'mcp add sample --url https://example.org/mcp')
    echo managed > "$file" ;;
  'mcp remove -s user sample'|'mcp remove sample')
    if [ "$client" = codex ] && [ -f "$HOME/busy" ]; then exit 1; fi
    /bin/rm "$file" ;;
  *) exit 2 ;;
esac
"#,
        )?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let sync = |expected| -> io::Result<String> {
        fs::write(&log, "")?;
        let output = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .env("HOME", home)
            .env("PATH", &bin)
            .current_dir(home)
            .args(["agents", "sync"])
            .output()?;
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(expected), "{error}");
        assert!(!error.contains("other"));
        for (path, contents) in preserved {
            assert_eq!(fs::read_to_string(home.join(path))?, contents);
        }
        fs::read_to_string(&log)
    };
    fs::write(&profile, "devbox\n")?;
    assert_eq!(sync(0)?.matches("mcp add").count(), 2);
    let before = fs::read(&lock)?;
    assert_eq!(sync(0)?, "claude mcp get sample\ncodex mcp get sample\n");
    assert_eq!(fs::read(&lock)?, before);

    fs::write(home.join("unknown"), "")?;
    fs::write(home.join("codex.sample"), "operator edit")?;
    assert!(!sync(1)?.contains("mcp add"));
    assert_eq!(
        fs::read_to_string(home.join("codex.sample"))?,
        "operator edit"
    );
    fs::write(&profile, "base\n")?;
    assert!(!sync(1)?.contains("codex mcp remove"));
    assert!(!home.join("claude.sample").exists());
    assert_eq!(fs::read(&lock)?, before);
    assert_eq!(
        fs::read_to_string(home.join("codex.sample"))?,
        "operator edit"
    );
    fs::write(home.join("codex.sample"), "managed\n")?;
    fs::remove_file(home.join("unknown"))?;
    fs::write(home.join("busy"), "")?;
    assert!(sync(1)?.contains("codex mcp remove sample"));
    assert_eq!(fs::read(&lock)?, before);
    fs::remove_file(home.join("busy"))?;
    assert_eq!(
        sync(0)?,
        "claude mcp get sample\ncodex mcp get sample\ncodex mcp remove sample\n"
    );
    assert!(!home.join("codex.sample").exists());
    assert!(sync(0)?.is_empty());
    Ok(())
}

#[test]
fn sync_requires_a_ready_profile_and_recovers_after_client_failure() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let bin = home.join("bin");
    let config = home.join(".config/dotfiles");
    let state = home.join(".local/state/dotfiles/agents");
    for dir in [&config, &bin, &home.join("agents")] {
        fs::create_dir_all(dir)?;
    }
    let run = |args: &[&str], expected| -> io::Result<()> {
        let result = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .env("HOME", home)
            .env("PATH", &bin)
            .current_dir(home)
            .args(["agents", "sync"])
            .args(args)
            .output()?;
        assert_eq!(
            result.status.code(),
            Some(expected),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(!home.join(".dotfiles-profile.lock").exists() && !state.join("sync.lock").exists());
        Ok(())
    };
    run(&[], 3)?;
    run(&["--profile", "unknown"], 2)?;
    fs::write(config.join("profile"), "base\n")?;
    run(&["--profile", "workstation"], 3)?;
    fs::write(
        config.join("profile.pending"),
        r#"{"from":"base","to":"workstation"}"#,
    )?;
    run(&[], 3)?;
    fs::remove_file(config.join("profile.pending"))?;
    assert!(!state.exists());
    fs::write(
        home.join("agents/layers.json"),
        r#"{"base":{"mcps":[{"name":"sample","url":"https://example.org"}]},"workstation":{},"devbox":{},"personal":{}}"#,
    )?;
    for name in ["recall", "claude", "codex", "opencode"] {
        let path = bin.join(name);
        fs::write(
            &path,
            r#"#!/bin/sh
set -eu
test -e "$HOME/.dotfiles-profile.lock/owner.json"
test -e "$HOME/.local/state/dotfiles/agents/sync.lock/owner.json"
echo "${0##*/} $*" >> "$HOME/log"
case "$*" in
  'mcp get sample') echo "Error: No MCP server named 'sample' found." >&2; exit 1 ;;
  'mcp add sample '*) if [ -f "$HOME/fail" ]; then exit 1; fi ;;
esac
"#,
        )?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    fs::write(home.join("fail"), "")?;
    run(&[], 1)?;
    assert!(!state.join("mcps.lock.json").exists());
    assert!(state.join("mcps.lock.json.installs").exists());
    fs::remove_file(home.join("fail"))?;
    run(&["--profile", "base", "--update"], 0)?;
    assert!(!state.join("mcps.lock.json.installs").exists());
    let lock = fs::read(state.join("mcps.lock.json"))?;
    run(&[], 0)?;
    assert_eq!(fs::read(state.join("mcps.lock.json"))?, lock);
    let log = fs::read_to_string(home.join("log"))?;
    assert!(
        log.contains("recall skill claude --install")
            && log.contains("recall skill codex --install")
    );
    assert!(home.join(".config/opencode/opencode.jsonc").exists());
    let check = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .env("HOME", home)
            .env("PATH", &bin)
            .current_dir(home)
            .args(["agents", "check"])
            .args(args)
            .output()
    };
    assert_eq!(check(&["--update"])?.status.code(), Some(2));
    assert!(check(&[])?.status.success());
    let settings = home.join(".config/opencode/opencode.jsonc");
    fs::write(&settings, "local")?;
    assert_eq!(check(&[])?.status.code(), Some(1));
    assert_eq!(fs::read_to_string(&settings)?, "local");
    assert_eq!(fs::read_to_string(home.join("log"))?, log);
    Ok(())
}

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new(clients: &[&str]) -> io::Result<Self> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        for dir in [
            "agents",
            "bin",
            ".config/dotfiles",
            ".local/state/dotfiles/agents",
        ] {
            fs::create_dir_all(home.join(dir))?;
        }
        fs::write(home.join(".config/dotfiles/profile"), "devbox personal\n")?;
        fs::write(
            home.join("agents/layers.json"),
            r#"{"base":{"mcps":[{"name":"shared","url":"https://example.org/mcp"}]},"devbox":{},"workstation":{},"personal":{}}"#,
        )?;
        for name in clients {
            let path = home.join("bin").join(name);
            fs::write(
                &path,
                r#"#!/bin/sh
set -eu
echo "${0##*/} $*" >> "$HOME/log"
case "${0##*/} $*" in
 'claude mcp get shared') echo 'URL: https://example.org/mcp' ;;
 'codex mcp get shared') echo 'url: https://example.org/mcp' ;;
 'recall skill claude --install'|'recall skill codex --install')
   if [ -f "$HOME/fail" ]; then echo conflict; echo 'token=private-value' >&2; exit 6; fi
   if [ -f "$HOME/hold" ]; then
     echo ready > "$HOME/ready"
     n=0
     while [ -f "$HOME/hold" ]; do n=$((n+1)); test "$n" -lt 500; /bin/sleep 0.02; done
   fi ;;
 *) exit 2 ;;
esac
"#,
            )?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self(tmp))
    }
    fn command(&self) -> Command {
        let home = self.0.path();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dotfiles"));
        cmd.env_clear()
            .env("HOME", home)
            .env("PATH", home.join("bin"))
            .current_dir(home)
            .args(["agents", "sync"]);
        cmd
    }
    fn run(&self, args: &[&str], exit: i32) -> io::Result<(String, String)> {
        let out = self.command().args(args).output()?;
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(out.status.code(), Some(exit), "{stderr}");
        assert!(!stderr.contains("private-value") && !stdout.contains("private-value"));
        if exit != 0 {
            assert!(!stdout.contains("Done."));
        }
        Ok((stdout, stderr))
    }
}

#[test]
fn recall_installs_once_per_shared_folder() -> io::Result<()> {
    for (commands, expected) in [
        (vec!["claude", "codex"], vec![]),
        (
            vec!["claude", "codex", "opencode", "recall"],
            vec![
                "recall skill claude --install",
                "recall skill codex --install",
            ],
        ),
        (
            vec!["opencode", "recall"],
            vec!["recall skill codex --install"],
        ),
    ] {
        let fixture = Fixture::new(&commands)?;
        fixture.run(&["--update"], 0)?;
        let log = fs::read_to_string(fixture.0.path().join("log"))?;
        assert_eq!(
            log.lines()
                .filter(|s| s.starts_with("recall "))
                .collect::<Vec<_>>(),
            expected
        );
    }
    Ok(())
}

#[test]
fn stage_failures_are_redacted_and_do_not_block_mcp_sync() -> io::Result<()> {
    let fixture = Fixture::new(&["claude", "opencode", "recall"])?;
    let home = fixture.0.path();
    let state = home.join(".local/state/dotfiles/agents");
    fs::write(state.join("plugins.lock.json"), "broken")?;
    fs::write(home.join("fail"), "")?;
    let (_, err) = fixture.run(&[], 1)?;
    assert_eq!(
        err.matches("(exit 6): conflict; token=[REDACTED]").count(),
        2,
        "{err}"
    );
    assert!(err.contains("Plugin sync failed: Invalid managed plugin lock"));
    assert!(fs::read_to_string(home.join("log"))?.contains("claude mcp get shared"));
    assert!(state.join("mcps.lock.json").exists());
    assert_eq!(
        fs::read_to_string(state.join("plugins.lock.json"))?,
        "broken"
    );
    Ok(())
}

#[test]
fn help_bad_arguments_profiles_and_invalid_catalog_never_start_a_client() -> io::Result<()> {
    let fixture = Fixture::new(&["claude", "codex", "recall"])?;
    let home = fixture.0.path();
    assert!(
        fixture
            .run(&["--help"], 0)?
            .0
            .contains("Usage: dotfiles agents")
    );
    let err = fixture.run(&["unexpected"], 2)?.1;
    assert!(err.contains("Usage: dotfiles agents") && err.contains("Unknown"));
    assert!(
        fixture
            .run(&["--profile", "unknown"], 2)?
            .1
            .contains("Unsupported expected profile")
    );
    assert!(
        fixture
            .run(&["--profile", "base"], 3)?
            .1
            .contains("Expected profile base but the profile marker contains devbox personal")
    );
    let catalog = home.join("agents/layers.json");
    fs::write(
        &catalog,
        fs::read_to_string(&catalog)?.replace("https:", "http:"),
    )?;
    assert!(fixture.run(&[], 1)?.1.contains("url must use https"));
    assert!(!home.join("log").exists());
    Ok(())
}

#[test]
fn legacy_skills_warn_once_without_naming_or_removing_installs() -> io::Result<()> {
    let fixture = Fixture::new(&["claude"])?;
    let home = fixture.0.path();
    let local = home.join("agents/local.json");
    let skill = home.join(".agents/skills/private-value/SKILL.md");
    fs::create_dir_all(skill.parent().unwrap())?;
    fs::write(&skill, "installed")?;
    fs::write(
        &local,
        r#"{"skills":[{"name":"private-value","source":"example/skills"}]}"#,
    )?;
    let err = fixture.run(&[], 0)?.1;
    assert_eq!(
        err.matches("Ignoring skills in agents/local.json: ship them in a plugin")
            .count(),
        1
    );
    assert_eq!(fs::read_to_string(skill)?, "installed");
    for quiet in ["{}", r#"{"skills":[]}"#, r#"{"plugins":[]}"#] {
        fs::write(&local, quiet)?;
        assert_eq!(fixture.run(&[], 0)?.1, "");
    }
    Ok(())
}

#[test]
fn concurrent_switch_cannot_publish_during_skill_install() -> io::Result<()> {
    use std::time::{Duration, Instant};
    let fixture = Fixture::new(&["claude", "recall"])?;
    let home = fixture.0.path();
    fs::write(home.join("hold"), "")?;
    let mut child = fixture.command().spawn()?;
    let start = Instant::now();
    while !home.join("ready").exists()
        && start.elapsed() < Duration::from_secs(5)
        && child.try_wait()?.is_none()
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    let switch = dotfiles::Transaction::begin(
        home,
        &["plan", "apply", "base", "--switch-profile"].map(String::from),
    );
    fs::remove_file(home.join("hold"))?;
    assert!(child.wait()?.success());
    assert!(home.join("ready").exists());
    assert!(
        switch
            .err()
            .expect("switch acquired lock")
            .to_string()
            .contains("profile lock")
    );
    assert!(!home.join(".config/dotfiles/profile.pending").exists());
    assert!(!home.join(".dotfiles-profile.lock").exists());
    assert_eq!(
        fs::read_to_string(home.join(".config/dotfiles/profile"))?,
        "devbox personal\n"
    );
    Ok(())
}

#[test]
fn environment_cannot_select_an_agent_profile_or_replace_a_missing_marker() -> io::Result<()> {
    let t = Fixture::new(&[])?;
    let home = t.0.path();
    let marker = home.join(".config/dotfiles/profile");
    let alternate = home.join("alternate");
    fs::write(&alternate, "base\n")?;
    for (action, redirect) in [
        ("sync", false),
        ("sync", true),
        ("doctor", false),
        ("doctor", true),
    ] {
        fs::write(&marker, "devbox personal\n")?;
        let run = |value: &str| {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_dotfiles"));
            cmd.env_clear();
            if redirect {
                cmd.env("DOTFILES_PROFILE_FILE", &alternate);
            }
            cmd.env("HOME", home)
                .env("PATH", home.join("bin"))
                .env("DOTFILES_PROFILE", value)
                .current_dir(home)
                .args(["agents", action])
                .output()
        };
        let result = run("base")?;
        assert!(
            String::from_utf8_lossy(&result.stdout).contains("Profile: devbox personal"),
            "{result:?}"
        );
        fs::remove_file(&marker)?;
        for value in ["base", "", "invalid"] {
            let result = run(value)?;
            assert_eq!(result.status.code(), Some(3), "{result:?}");
            assert!(!marker.exists());
        }
    }
    Ok(())
}
