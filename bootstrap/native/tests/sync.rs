use std::{fs, io, os::unix::fs::PermissionsExt, process::Command};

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
