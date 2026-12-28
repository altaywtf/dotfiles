#![cfg(feature = "test-chezmoi")]
use std::{
    env, fs, io,
    os::unix::fs::{PermissionsExt, symlink},
    process::Command,
};

#[test]
fn desktop_is_opt_in_for_mac_devbox_checks_only() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    for args in [
        ["check", "base", "--desktop"],
        ["apply", "devbox", "--desktop"],
        ["check", "--desktop", "--desktop"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .env("HOME", tmp.path())
            .args(args)
            .output()?;
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
    Ok(())
}

#[test]
fn switch_commits_only_after_client_sync_and_settings_render() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let bin = home.join("bin");
    let repo = home.join("repo");
    let marker = home.join(".config/dotfiles/profile");
    let pending = marker.with_file_name("profile.pending");
    for dir in [
        "agents",
        "chezmoi/.chezmoitemplates",
        "chezmoi/private_dot_config/mise",
        "chezmoi/private_dot_claude",
    ] {
        fs::create_dir_all(repo.join(dir))?;
    }
    fs::create_dir_all(&bin)?;
    let chez = env::split_paths(&env::var_os("PATH").unwrap())
        .map(|d| d.join("chezmoi"))
        .find(|p| p.is_file())
        .unwrap()
        .canonicalize()?;
    symlink(chez, bin.join("chezmoi"))?;
    symlink("/usr/bin/false", bin.join("systemctl"))?;
    fs::write(
        repo.join("chezmoi/.chezmoitemplates/mise.toml"),
        "[tools]\nchezmoi='2.60.0'\n",
    )?;
    fs::write(
        repo.join("chezmoi/private_dot_config/mise/config.toml"),
        "[tools]\nnode='24.0.0'\n",
    )?;
    fs::write(repo.join("chezmoi/private_dot_claude/settings.json"), "{}")?;
    fs::write(
        repo.join("agents/layers.json"),
        r#"{"base":{},"workstation":{},"devbox":{},"personal":{}}"#,
    )?;
    let script = |name: &str, contents: &str| -> io::Result<()> {
        let path = bin.join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{contents}\n"))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
    };
    script(
        "mise",
        r#"
case "$*" in
  '--no-config which chezmoi '*) echo "$HOME/bin/chezmoi";;
  'where node@24.0.0') exit 1;;
  'install') /bin/mkdir -p "$HOME/runtime"; echo '#!/bin/sh
echo v24.0.0' > "$HOME/runtime/node"; /bin/chmod +x "$HOME/runtime/node";;
  'which node') echo "$HOME/runtime/node";;
  'where node') echo "$HOME/runtime";;
  'run --global dotfiles:runtime-packages') echo "$MISE_ENV" >> "$HOME/runs";;
  'ls --current --missing --no-header') ;;
  *) exit 2;;
esac"#,
    )?;
    script(
        "codex",
        r#"
test "$1" = app-server
read -r line
echo '{"id":0,"result":{}}'
read -r line
read -r line
echo '{"id":2,"result":{"layers":[]}}'
read -r line
echo '' > "$CODEX_HOME/config.toml"
echo '{"id":1,"result":{}}'"#,
    )?;
    script(
        "recall",
        r#"
test -f "$HOME/.dotfiles-profile.lock/owner.json"
echo 'plugin' > "$HOME/.claude/settings.json"
test ! -f "$HOME/fail""#,
    )?;
    let invoke = |command: &str, args: &[&str], code| -> io::Result<()> {
        let owner = home.join(".dotfiles-profile.lock/owner.json");
        let before = fs::read(&owner).ok();
        let result = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .current_dir(&repo)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &bin)
            .env("MISE_ENV", "wrong")
            .env("CODEX_HOME", home.join("custom-codex"))
            .arg(command)
            .args(args)
            .output()?;
        assert_eq!(
            result.status.code(),
            Some(code),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read(&owner).ok(), before);
        assert_eq!(
            home.join(".dotfiles-profile.lock").exists(),
            before.is_some()
        );
        Ok(())
    };
    let run = |args: &[&str], code| invoke("apply", args, code);
    invoke("maintain", &[], 2)?;
    #[cfg(target_os = "linux")]
    invoke("agent", &["maintain"], 2)?;
    assert!(!marker.exists());
    let lock = dotfiles::Transaction::begin(&home, &["plan", "apply"].map(String::from))?;
    run(&[], 3)?;
    drop(lock);
    fs::create_dir(repo.join("maintenance"))?;
    fs::write(repo.join("maintenance/run.ts"), "")?;
    fs::write(
        repo.join("chezmoi/dot_scheduled.tmpl"),
        "{{ if .temporarySource }}omitted{{ else }}enabled{{ end }}",
    )?;
    run(&[], 0)?;
    assert_eq!(fs::read_to_string(home.join(".scheduled"))?, "omitted");
    assert_eq!(fs::read_to_string(&marker)?.trim(), "base");
    fs::create_dir_all(repo.join("bootstrap/native"))?;
    fs::write(repo.join("bootstrap/native/active"), "")?;
    let switch = ["base", "--personal", "--switch-profile"];
    fs::write(home.join("fail"), "")?;
    run(&switch, 1)?;
    assert!(pending.exists());
    invoke("maintain", &[], 3)?;
    assert!(pending.exists());
    assert_eq!(fs::read_to_string(&marker)?.trim(), "base personal");
    run(&[], 3)?;
    fs::remove_file(home.join("fail"))?;
    run(&switch, 0)?;
    assert!(!pending.exists());
    run(&[], 0)?;
    assert_eq!(fs::read_to_string(home.join(".scheduled"))?, "enabled");
    assert_eq!(
        fs::read_to_string(home.join(".claude/settings.json"))?,
        "{}"
    );
    assert_eq!(
        fs::read_to_string(home.join("runs"))?,
        "base\nbase,personal\nbase,personal\nbase,personal\n"
    );
    fs::create_dir_all(home.join("android"))?;
    #[cfg(target_os = "macos")]
    {
        fs::create_dir_all(repo.join("chezmoi/.chezmoidata"))?;
        fs::write(
            repo.join("chezmoi/.chezmoidata/xcode.json"),
            r#"{"version":1,"release":"27.3","build":"27C47"}"#,
        )?;
        script("xcodes", "echo '27.3 (27C47) [Universal] (Selected)'")?;
        fs::create_dir(repo.join("homebrew"))?;
        fs::write(repo.join("homebrew/Brewfile"), "brew \"git\"\n")?;
        script(
            "brew",
            r#"
case "$*" in
    'trust --help') exit 0;;
    'trust --tap example/tools') echo trust >> "$HOME/packages"; exit 0;;
esac
test "$HOMEBREW_BUNDLE_DOTFILES_PROFILE" = 'base personal'
test "$HOMEBREW_NO_AUTO_UPDATE" = 1
case "$*" in
    'bundle --no-upgrade --file '*) test -f "$4"; echo install >> "$HOME/packages";;
    'bundle check --no-upgrade --file '*)
        test -f "$5"
        if [ -e "$HOME/missing-brew" ]; then
            echo 'Missing formula: git'
            echo 'Missing cask: example' >&2
            exit 1
        fi;;
    'bundle cleanup --file '*) test -f "$4"; if [ -e "$HOME/drift" ]; then echo 'Would uninstall old'; exit 1; fi ;;
    *) exit 1;;
esac"#,
        )?;
    }
    script(
        "zsh",
        r#"
test "$MISE_ENV" = base,personal
test -z "${UNRELATED:-}"
case "$2" in
    'mise doctor') if [ -e "$HOME/bad-path" ]; then echo 'tool paths are not first in PATH' >&2; fi;;
    'mise where node'|'npm config get prefix') echo "$HOME/runtime";;
    'mise which node'|'npm exec '*) echo "$HOME/runtime/bin/node";;
    'npm root --global') echo "$HOME/runtime/lib/node_modules";;
    'gh auth status '*) echo 0;;
    'printf %s "$ANDROID_HOME"') echo "$HOME/android";;
    'command -v adb') echo "$HOME/android/platform-tools/adb";;
    'command -v emulator') echo "$HOME/android/emulator/emulator";;
    'command -v sdkmanager') echo "$HOME/android/cmdline-tools/latest/bin/sdkmanager";;
esac"#,
    )?;
    let check = || {
        Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .current_dir(&repo)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &bin)
            .env("DOTFILES_ZSH_BIN", bin.join("zsh"))
            .env("UNRELATED", "private")
            .env("CODEX_HOME", home.join("custom-codex"))
            .env("DOTFILES_SKIP_SPOTLIGHT_CHECK", "1")
            .arg("check")
            .output()
    };
    let result = check()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    #[cfg(target_os = "macos")]
    {
        fs::write(home.join("drift"), "")?;
        let failed = check()?;
        assert_eq!(failed.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&failed.stderr).contains("Would uninstall old"));
        fs::remove_file(home.join("drift"))?;
        fs::write(home.join("missing-brew"), "")?;
        let failed = check()?;
        assert_eq!(failed.status.code(), Some(1));
        let detail = String::from_utf8_lossy(&failed.stderr);
        assert!(detail.contains("homebrew/Brewfile"));
        assert!(detail.contains("Missing formula: git"));
        assert!(detail.contains("Missing cask: example"));
        fs::remove_file(home.join("missing-brew"))?;
    }
    let config = home.join("custom-codex/config.toml");
    fs::write(&config, "forced_login_method = 'chatgpt'\n")?;
    let failed = check()?;
    assert_eq!(failed.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&failed.stderr).contains("forced_login_method"));
    fs::write(config, "")?;
    fs::write(home.join("bad-path"), "")?;
    let result = check()?;
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("tool paths are not first"));
    assert_eq!(fs::read_to_string(home.join("runs"))?.lines().count(), 4);
    invoke("maintain", &["base"], 2)?;
    invoke("maintain", &[], 0)?;
    assert!(!home.join("packages").exists());
    assert_eq!(fs::read_to_string(&marker)?.trim(), "base personal");
    assert_eq!(fs::read_to_string(home.join("runs"))?.lines().count(), 5);
    #[cfg(target_os = "macos")]
    {
        fs::write(
            repo.join("homebrew/Brewfile"),
            "tap \"example/tools\"\nbrew \"git\"\n",
        )?;
        fs::write(home.join("missing-brew"), "")?;
        invoke("maintain", &[], 0)?;
        assert_eq!(
            fs::read_to_string(home.join("packages"))?,
            "trust\ninstall\n"
        );
    }
    Ok(())
}
