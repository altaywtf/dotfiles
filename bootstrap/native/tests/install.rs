#![cfg(feature = "test-chezmoi")]
use std::{
    env, fs, io,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    process::Command,
};

#[cfg(target_os = "linux")]
#[test]
fn dedicated_account_preview_matches_runtime_operations() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path();
    let repo = home.join("repo");
    fs::create_dir_all(repo.join("bootstrap"))?;
    fs::create_dir_all(repo.join("chezmoi/.chezmoitemplates"))?;
    fs::write(
        repo.join("bootstrap/agent.json"),
        r#"{"@steipete/summarize":"1.0.0"}"#,
    )?;
    fs::write(
        repo.join("chezmoi/.chezmoitemplates/mise.toml"),
        "[tools]\nnode='24.0.0'\npnpm='10.0.0'\n'github:anomalyco/tear'='2.0.0'\n",
    )?;
    let bin = home.join(".local/share/mise/installs/node/24.0.0/bin");
    fs::create_dir_all(&bin)?;
    for name in ["mise", "npm"] {
        let tool = bin.join(name);
        fs::write(
            &tool,
            r#"#!/bin/sh
set -eu
test "$CI" = true
test -f "$HOME/.config/mise/config.toml"
case "${0##*/} $*" in
    'mise install github:anomalyco/tear@2.0.0') echo tear.install;;
    'mise install node@24.0.0') echo node.install;;
    'npm install --global pnpm@10.0.0') echo pnpm.install;;
    'npm install --global @steipete/summarize@1.0.0') echo summarize.install;;
    'mise reshim') echo mise.reshim;;
    *) exit 1;;
esac >> "$HOME/actions"
"#,
        )?;
        fs::set_permissions(tool, fs::Permissions::from_mode(0o755))?;
    }
    let invoke = |command| -> io::Result<serde_json::Value> {
        let out = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .current_dir(&repo)
            .env_clear()
            .env("HOME", home)
            .env("PATH", &bin)
            .args([command, "agent"])
            .output()?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(serde_json::from_slice(&out.stdout)?)
    };
    let preview = invoke("diff")?;
    assert!(!home.join(".config/mise/config.toml").exists());
    assert!(!home.join(".config/dotfiles/profile").exists());
    assert!(!home.join("actions").exists());
    assert_eq!(invoke("apply")?, preview);
    let config = fs::read_to_string(home.join(".config/mise/config.toml"))?;
    let config: toml::Value = toml::from_str(&config).unwrap();
    assert_eq!(config["tools"]["node"].as_str(), Some("24.0.0"));
    assert_eq!(
        fs::read_to_string(home.join(".config/dotfiles/profile"))?.trim(),
        "agent"
    );
    let observed = fs::read_to_string(home.join("actions"))?;
    let mut changes = vec!["mise.config"];
    changes.extend(observed.lines());
    changes.push("profile.record");
    assert_eq!(preview, serde_json::json!({"changes":changes}));
    Ok(())
}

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

#[cfg(target_os = "linux")]
#[path = "install/obsolete_repair.rs"]
mod obsolete_repair;

fn install_fixture(home: &std::path::Path) -> io::Result<impl Fn(&str, &str) -> io::Result<()>> {
    let bin = home.join("bin");
    let repo = home.join("repo");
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
    symlink(chez, bin.join("renderer"))?;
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
    let script = move |name: &str, contents: &str| -> io::Result<()> {
        let path = bin.join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{contents}\n"))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
    };
    script(
        "systemctl",
        r#"echo "$*" >> "$HOME/systemctl-calls"
test -f "$HOME/fail-policy"
if [ "$2" = daemon-reload ]; then exit 91; fi"#,
    )?;
    script(
        "launchctl",
        r#"echo "$*" >> "$HOME/launchctl-calls"; exit 91"#,
    )?;
    script(
        "chezmoi",
        r#"
case "$*" in
  *' --force apply')
    /bin/cat "$HOME/.dotfiles-profile.lock/owner.json" > "$HOME/apply-owner"
    echo apply-dotfiles >> "$HOME/actions"
    test ! -f "$HOME/fail-files";;
  *" --force apply --parent-dirs $HOME/.claude/settings.json")
    test "$(/bin/cat "$HOME/.dotfiles-profile.lock/owner.json")" = "$(/bin/cat "$HOME/apply-owner")"
    echo render-settings >> "$HOME/actions"
    test ! -f "$HOME/fail-render";;
esac
exec "$HOME/bin/renderer" "$@""#,
    )?;
    script(
        "mise",
        r#"
case "$*" in
  '--no-config which chezmoi '*) echo lookup >> "$HOME/lookups"; echo "$HOME/bin/chezmoi";;
  'where node@24.0.0') exit 1;;
  'install') test ! -f "$HOME/fail-runtime"; /bin/mkdir -p "$HOME/runtime/bin"; echo '#!/bin/sh
echo v24.0.0' > "$HOME/runtime/bin/node"; /bin/chmod +x "$HOME/runtime/bin/node";;
  'which node') echo "$HOME/runtime/bin/node";;
  'where node') echo "$HOME/runtime";;
  'run --global dotfiles:runtime-packages')
    test -f "$HOME/.scheduled"
    echo "$MISE_ENV" >> "$HOME/runs"
    echo install-runtimes >> "$HOME/actions";;
  'ls --current --missing --no-header') ;;
  *) exit 2;;
esac"#,
    )?;
    script(
        "codex",
        r#"
test "$1" = app-server
echo configure-codex >> "$HOME/actions"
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
test "$(/bin/cat "$HOME/.dotfiles-profile.lock/owner.json")" = "$(/bin/cat "$HOME/apply-owner")"
echo sync-agents >> "$HOME/actions"
if [ -e "$HOME/keep-plugin" ]; then
    :
elif [ -e "$HOME/enable-plugin" ]; then
    echo '{"enabledPlugins":{"kit@kit":true},"localPreference":"keep"}' > "$HOME/.claude/settings.json"
else
    echo 'plugin' > "$HOME/.claude/settings.json"
fi
test ! -f "$HOME/fail""#,
    )?;
    Ok(script)
}

#[test]
fn switch_commits_only_after_client_sync_and_settings_render() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let bin = home.join("bin");
    let repo = home.join("repo");
    let script = install_fixture(&home)?;
    let marker = home.join(".config/dotfiles/profile");
    let pending = marker.with_file_name("profile.pending");
    let invoke = |command: &str, args: &[&str], code| -> io::Result<String> {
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
        Ok(String::from_utf8(if code == 0 {
            result.stdout
        } else {
            result.stderr
        })
        .unwrap())
    };
    let run = |args: &[&str], code| invoke("apply", args, code);
    invoke("maintain", &[], 2)?;
    #[cfg(target_os = "linux")]
    invoke("agent", &["maintain"], 2)?;
    assert!(!marker.exists());
    let lock = dotfiles::Transaction::begin(&home, &["plan", "apply"].map(String::from))?;
    assert!(run(&[], 3)?.contains("profile lock"));
    assert!(invoke("agents", &["sync"], 3)?.contains("profile lock"));
    assert!(!home.join("actions").exists());
    drop(lock);
    // A leftover legacy runner without its dependencies must not hide native jobs.
    fs::create_dir(repo.join("maintenance"))?;
    fs::write(repo.join("maintenance/run.ts"), "")?;
    fs::write(
        repo.join("chezmoi/dot_scheduled.tmpl"),
        "{{ if .temporarySource }}omitted{{ else }}rendered{{ end }}",
    )?;
    let first = home.join("initial");
    fs::create_dir(&first)?;
    symlink(&bin, first.join("bin"))?;
    let initial = |args: &[&str], code| -> io::Result<String> {
        let result = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .current_dir(&repo)
            .env_clear()
            .env("HOME", &first)
            .env("DOTFILES_TEMPORARY_SOURCE", "1")
            .env("PATH", &bin)
            .args(args)
            .output()?;
        assert_eq!(result.status.code(), Some(code), "{result:?}");
        if code == 1 {
            assert!(String::from_utf8_lossy(&result.stderr).contains("runs updates from"));
        }
        if code == 2 && args.contains(&"--agent-source") {
            assert!(String::from_utf8_lossy(&result.stderr).contains("existing directory"));
        }
        Ok(String::from_utf8(result.stdout).unwrap())
    };
    let initial_marker = first.join(".config/dotfiles/profile");
    let stop = first.join("fail-policy");
    fs::write(&stop, "")?;
    initial(&["apply", "devbox", "--agent-source", "missing"], 2)?;
    assert!(!initial_marker.exists());
    assert!(!first.join("lookups").exists());
    assert!(!initial_marker.with_file_name("agent-source").exists());
    // A macOS devbox apply invokes the user's actual launchd domain, even with a temporary HOME.
    #[cfg(target_os = "linux")]
    {
        assert!(!initial(&["apply", "devbox", "--personal"], 91)?.contains("Applied"));
        assert_eq!(fs::read(&initial_marker)?, b"devbox personal\n");
        assert_eq!(fs::read(first.join("actions"))?, b"apply-dotfiles\n");
        assert!(!initial_marker.with_file_name("profile.pending").exists());
        assert!(initial(&["diff"], 0)?.contains("steps for devbox personal:"));
        initial(&["apply", "base"], 2)?;
        initial(&["files", "apply", "--profile", "base"], 2)?;
    }
    fs::remove_file(stop)?;
    let role = if cfg!(target_os = "macos") {
        "base"
    } else {
        "devbox personal"
    };
    assert!(initial(&["apply"], 0)?.contains(&format!("Applied {role}")));
    assert_eq!(fs::read_to_string(first.join(".scheduled"))?, "omitted");
    assert_eq!(fs::read_to_string(&initial_marker)?, format!("{role}\n"));
    let job = first.join(".config/systemd/user/dotfiles-software-update.service");
    fs::create_dir_all(job.parent().unwrap())?;
    let legacy = format!(
        "ExecStart=\"node\" \"{}/maintenance/run.ts\"",
        repo.display()
    );
    fs::write(&job, &legacy)?;
    initial(&["diff"], 1)?;
    initial(&["apply"], 1)?;
    assert_eq!(fs::read_to_string(&job)?, legacy);
    fs::remove_file(job)?;
    let compare = |args: &[&str]| -> io::Result<()> {
        let actions = home.join("actions");
        fs::write(&actions, "")?;
        let before = fs::read(&marker).ok();
        let preview = invoke("diff", args, 0)?;
        assert_eq!(fs::read(&marker).ok(), before);
        assert!(!pending.exists());
        assert_eq!(fs::read_to_string(&actions)?, "");
        let mut apply = args.to_vec();
        if before.is_some() {
            apply.push("--switch-profile");
        } else {
            assert!(!home.join(".scheduled").exists());
        }
        run(&apply, 0)?;
        let observed = fs::read_to_string(actions)?;
        assert_eq!(
            preview
                .lines()
                .skip(1)
                .take_while(|s| !s.is_empty())
                .collect::<Vec<_>>(),
            observed.lines().collect::<Vec<_>>(),
            "{args:?}"
        );
        Ok(())
    };
    #[cfg(target_os = "macos")]
    for (args, first, browse) in [
        (&["devbox"][..], None, false),
        (
            &["devbox", "--personal"][..],
            Some("install-openmono"),
            false,
        ),
        (&["workstation"][..], None, true),
        (
            &["workstation", "--personal"][..],
            Some("install-openmono"),
            true,
        ),
    ] {
        let preview = invoke("diff", args, 0)?;
        let mut expected = Vec::from_iter(first);
        if args[0] == "workstation" {
            expected.push("install-workstation-apps");
        }
        expected.push("apply-dotfiles");
        if args[0] == "devbox" {
            expected.push("disable-photo-analysis");
        }
        expected.extend(["install-runtimes", "configure-codex"]);
        if browse {
            expected.push("install-browse");
        }
        expected.extend(["sync-agents", "render-settings"]);
        assert_eq!(
            preview
                .lines()
                .skip(1)
                .take_while(|s| !s.is_empty())
                .collect::<Vec<_>>(),
            expected
        );
    }
    let disabled = home.join(".local/state/dotfiles/updates/software-update.disabled");
    fs::create_dir_all(disabled.parent().unwrap())?;
    fs::write(&disabled, "opt-out")?;
    compare(&[])?;
    assert_eq!(fs::read_to_string(home.join(".scheduled"))?, "rendered");
    assert_eq!(fs::read(&disabled)?, b"opt-out");
    assert_eq!(fs::read_to_string(&marker)?.trim(), "base");
    let switch = ["base", "--personal", "--switch-profile"];
    let lookups = fs::read(home.join("lookups"))?;
    let config = marker.parent().unwrap();
    fs::set_permissions(config, fs::Permissions::from_mode(0o777))?;
    let unsafe_path = invoke("check", &[], 3)?;
    assert!(unsafe_path.contains(&format!("unsafe path: {}", config.display())));
    assert!(!unsafe_path.contains("chmod 600"));
    fs::set_permissions(config, fs::Permissions::from_mode(0o700))?;
    let refused = run(&["base", "--personal"], 2)?;
    assert!(refused.contains("recorded as base") && refused.contains("--switch-profile"));
    run(
        &[
            "base",
            "--personal",
            "--switch-profile",
            "--agent-source",
            ".",
        ],
        2,
    )?;
    run(&["base", "--personal", "--agent-source", "."], 2)?;
    assert_eq!(fs::read(home.join("lookups"))?, lookups);
    assert_eq!(fs::read(&marker)?, b"base\n");
    assert!(!pending.exists());
    assert!(!marker.with_file_name("agent-source").exists());
    for (failure, saved) in [
        ("fail-files", "base"),
        ("fail-runtime", "base personal"),
        ("fail", "base personal"),
    ] {
        let flag = home.join(failure);
        fs::write(&flag, "")?;
        run(&switch, 1)?;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(&pending)?)?,
            serde_json::json!({"from":"base","to":"base personal"})
        );
        assert_eq!(fs::read_to_string(&marker)?.trim(), saved);
        let operations = fs::read(home.join("actions"))?;
        for (command, args) in [
            ("maintain", &[][..]),
            ("apply", &[]),
            ("check", &[]),
            ("apply", &["devbox", "--switch-profile"]),
            ("agents", &["sync", "--profile", "base personal"]),
        ] {
            let detail = invoke(command, args, 3)?;
            assert!(
                detail.contains("./dotfiles apply base --personal --switch-profile"),
                "{command}: {detail}"
            );
        }
        assert_eq!(fs::read(home.join("actions"))?, operations);
        assert!(pending.exists());
        fs::remove_file(flag)?;
    }
    fs::write(&marker, "devbox\n")?;
    assert!(run(&switch, 3)?.contains("inconsistent"));
    fs::write(&marker, "base personal\n")?;
    fs::write(home.join("fail-render"), "")?;
    run(&switch, 1)?;
    assert!(pending.exists());
    assert_eq!(
        fs::read_to_string(home.join(".claude/settings.json"))?,
        "plugin\n"
    );
    fs::remove_file(home.join("fail-render"))?;
    run(&switch, 0)?;
    assert!(!pending.exists());
    run(&[], 0)?;
    assert_eq!(fs::read_to_string(home.join(".scheduled"))?, "rendered");
    assert_eq!(fs::read(&disabled)?, b"opt-out");
    assert_eq!(
        fs::read_to_string(home.join(".claude/settings.json"))?,
        "{}"
    );
    assert_eq!(
        fs::read_to_string(home.join("runs"))?,
        "base\nbase,personal\nbase,personal\nbase,personal\nbase,personal\n"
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
    --prefix) echo "$HOME"; exit 0;;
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
    'mise which node'|"npm exec --offline --call 'command -v node'") echo "$HOME/runtime/bin/node";;
    'npm root --global') echo "$HOME/runtime/lib/node_modules";;
    'gh auth status '*) echo 0;;
    'printf %s "$ANDROID_HOME"') echo "$HOME/android";;
    'command -v adb') echo "$HOME/android/platform-tools/adb";;
    'command -v emulator') echo "$HOME/android/emulator/emulator";;
    'command -v sdkmanager') echo "$HOME/android/cmdline-tools/latest/bin/sdkmanager";;
esac"#,
    )?;
    let check_with = |args: &[&str]| {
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
            .args(args)
            .output()
    };
    let check = || check_with(&[]);
    let installed = fs::metadata(&marker)?;
    let actions = fs::read(home.join("actions"))?;
    let explicit = check_with(&["--profile", "base personal"])?;
    assert!(explicit.status.success(), "{explicit:?}");
    assert_eq!(
        explicit.stdout,
        b"Checked base personal files, agents, runtimes and shell\n"
    );
    assert_eq!(fs::read(&marker)?, b"base personal\n");
    assert_eq!(fs::metadata(&marker)?.ino(), installed.ino());
    assert_eq!(fs::metadata(&marker)?.modified()?, installed.modified()?);
    assert!(!pending.try_exists()?);
    assert!(!home.join(".dotfiles-profile.lock").try_exists()?);
    assert_eq!(fs::read(home.join("actions"))?, actions);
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
    let explicit = check_with(&["--profile", "base personal"])?;
    assert_eq!(explicit.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&explicit.stderr).contains("tool paths are not first"));
    assert_eq!(fs::read_to_string(home.join("runs"))?.lines().count(), 5);
    invoke("maintain", &["base"], 2)?;
    let installed = fs::metadata(&marker)?.ino();
    fs::write(home.join("actions"), "")?;
    maintain_after_writer_releases_lock(&home, &bin, &repo)?;
    assert_eq!(fs::metadata(&marker)?.ino(), installed);
    assert!(fs::read_to_string(home.join("actions"))?.ends_with("sync-agents\nrender-settings\n"));
    invoke("maintain", &[], 0)?;
    assert_eq!(fs::metadata(&marker)?.ino(), installed);
    assert!(!home.join("packages").exists());
    assert_eq!(fs::read_to_string(&marker)?.trim(), "base personal");
    assert_eq!(fs::read_to_string(home.join("runs"))?.lines().count(), 7);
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
    #[cfg(target_os = "linux")]
    compare(&["devbox"])?;
    compare(&["base", "--personal"])?;
    #[cfg(target_os = "macos")]
    assert!(!home.join("systemctl-calls").exists());
    #[cfg(target_os = "linux")]
    {
        compare(&["devbox", "--managed"])?;
        compare(&["devbox", "--personal"])?;
        fs::remove_file(bin.join("systemctl"))?;
        run(&[], 0)?;
        let manager = r#"
echo "$*" >> "$HOME/services"
test "$1" = --user
case "$2" in
    show-environment)
        if [ -e "$HOME/offline" ]; then exit 1; fi
        if [ -e "$HOME/daemon-reload.spawn" ]; then /bin/rm "$0"; fi
        echo OTHER=value
        /bin/cat "$HOME/path";;
    daemon-reload)
        if [ -e "$HOME/set-environment.spawn" ]; then /bin/rm "$0"; fi;;
    set-environment) echo "$3" > "$HOME/path";;
    *) exit 32;;
esac
if [ -e "$HOME/$2.exit" ]; then exit 7; fi"#;
        script("systemctl", manager)?;
        let calls = home.join("services");
        invoke("diff", &[], 0)?;
        assert!(!calls.exists());
        fs::write(home.join("offline"), "")?;
        run(&[], 0)?;
        assert_eq!(fs::read_to_string(&calls)?, "--user show-environment\n");
        fs::remove_file(home.join("offline"))?;
        let h = home.display();
        let path = home.join("path");
        fs::write(
            &path,
            format!(
                "PATH=/custom/bin:{h}/.local/bin:/usr/bin:{h}/.local/share/mise/shims:{h}/.local/share/mise/shims\n"
            ),
        )?;
        let expected = format!(
            "PATH={h}/.local/share/mise/shims:{h}/.local/libexec/dotfiles/bin:{h}/.local/bin:/custom/bin:/usr/bin\n"
        );
        for _ in 0..2 {
            fs::write(&calls, "")?;
            run(&[], 0)?;
            assert_eq!(fs::read_to_string(&path)?, expected);
            assert_eq!(
                fs::read_to_string(&calls)?,
                format!(
                    "--user show-environment\n--user daemon-reload\n--user set-environment {expected}"
                )
            );
        }
        for operation in ["daemon-reload", "set-environment"] {
            for failure in ["exit", "spawn"] {
                script("systemctl", manager)?;
                let flag = home.join(format!("{operation}.{failure}"));
                fs::write(&flag, "")?;
                let detail = run(&[], if failure == "exit" { 7 } else { 1 })?;
                assert!(
                    detail.contains(&format!("systemctl --user {operation}")),
                    "{detail}"
                );
                if failure == "exit" {
                    assert!(detail.contains("exit status: 7"), "{detail}");
                } else {
                    assert!(detail.contains("No such file"), "{detail}");
                }
                fs::remove_file(flag)?;
            }
        }
    }
    let claude = repo.join("chezmoi/private_dot_claude");
    fs::remove_file(claude.join("settings.json"))?;
    fs::copy(
        "../../chezmoi/private_dot_claude/modify_private_settings.json",
        claude.join("modify_private_settings.json"),
    )?;
    fs::copy(
        "../../chezmoi/.chezmoitemplates/fragment",
        repo.join("chezmoi/.chezmoitemplates/fragment"),
    )?;
    fs::write(first.join("enable-plugin"), "")?;
    initial(&["apply", "--agent-source", repo.to_str().unwrap()], 0)?;
    assert_eq!(
        fs::read_to_string(initial_marker.with_file_name("agent-source"))?,
        format!("{}\n", repo.display())
    );
    assert_eq!(fs::read_to_string(initial_marker)?, format!("{role}\n"));
    let settings = first.join(".claude/settings.json");
    let settled = fs::read(&settings)?;
    let value: serde_json::Value = serde_json::from_slice(&settled)?;
    assert_eq!(
        value["enabledPlugins"],
        serde_json::json!({"kit@kit":true,"kit@inline":false})
    );
    assert_eq!(value["localPreference"], "keep");
    initial(&["files", "apply", "--profile", role], 0)?;
    assert_eq!(fs::read_to_string(first.join(".scheduled"))?, "omitted");
    assert_eq!(fs::read(&settings)?, settled);
    #[cfg(target_os = "linux")]
    verify_gateway_switches(&first, &bin, &repo)?;
    #[cfg(target_os = "macos")]
    verify_startup_cleanup(&bin, &repo)?;
    assert!(!home.join("launchctl-calls").exists());
    assert!(!first.join("launchctl-calls").exists());
    Ok(())
}

#[cfg(target_os = "macos")]
fn verify_startup_cleanup(bin: &std::path::Path, repo: &std::path::Path) -> io::Result<()> {
    let source = repo.join("chezmoi");
    let template = "private_Library/LaunchAgents/local.dotfiles.opencode.plist.tmpl";
    fs::create_dir_all(source.join("private_Library/LaunchAgents"))?;
    fs::create_dir_all(source.join(".chezmoidata"))?;
    for file in [template, ".chezmoiignore.tmpl", ".chezmoidata/source.json"] {
        fs::copy(
            std::path::Path::new("../../chezmoi").join(file),
            source.join(file),
        )?;
    }
    for edited in [false, true] {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().canonicalize()?;
        symlink(bin, home.join("bin"))?;
        fs::write(home.join("keep-plugin"), "")?;
        let run = |args: &[&str]| -> io::Result<String> {
            let out = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
                .current_dir(repo)
                .env_clear()
                .env("HOME", &home)
                .env("PATH", bin)
                .args(args)
                .output()?;
            assert!(out.status.success(), "{out:?}");
            Ok(String::from_utf8(out.stderr).unwrap())
        };
        // Only the files command can seed a devbox without touching the launchd domain.
        run(&["files", "apply", "--profile", "devbox personal"])?;
        let plist = home.join("Library/LaunchAgents/local.dotfiles.opencode.plist");
        assert!(fs::read_to_string(&plist)?.contains("local.dotfiles.opencode.devbox"));
        if edited {
            fs::write(&plist, "custom startup\n")?;
        }
        let detail = run(&["apply", "base", "--switch-profile"])?;
        assert!(detail.contains("Photos analysis remains disabled"));
        if edited {
            assert!(detail.contains(&format!("Kept modified or unverified {}", plist.display())));
            assert_eq!(fs::read(plist)?, b"custom startup\n");
        } else {
            assert!(!plist.try_exists()?);
        }
        assert!(!home.join("launchctl-calls").exists());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn verify_gateway_switches(
    home: &std::path::Path,
    bin: &std::path::Path,
    repo: &std::path::Path,
) -> io::Result<()> {
    let config = home.join(".config/dotfiles");
    let gateway = config.join("gatewai.json");
    let settings = home.join(".claude/settings.json");
    let read =
        || -> io::Result<serde_json::Value> { Ok(serde_json::from_slice(&fs::read(&settings)?)?) };
    let switch = |personal, code| -> io::Result<String> {
        let args = if personal {
            &["devbox", "--personal"][..]
        } else {
            &["base"][..]
        };
        let out = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .current_dir(repo)
            .env_clear()
            .env("HOME", home)
            .env("PATH", bin)
            .arg("apply")
            .args(args)
            .arg("--switch-profile")
            .output()?;
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        let pending = config.join("profile.pending");
        if code == 0 {
            assert!(!pending.exists());
            let expected = if personal {
                "devbox personal\n"
            } else {
                "base\n"
            };
            assert_eq!(fs::read_to_string(config.join("profile"))?, expected);
        } else {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&fs::read(pending)?)?,
                serde_json::json!({"from":"devbox personal","to":"base"})
            );
        }
        let detail = String::from_utf8(out.stderr).unwrap();
        assert!(!detail.contains("fixture-only"));
        Ok(detail)
    };
    fs::write(home.join("keep-plugin"), "")?;
    let original = r#"{"keyCommand":"fixture-only","baseUrl":"https://example.test/v1"}"#;
    fs::write(&gateway, original)?;
    switch(true, 0)?;
    assert_eq!(read()?["apiKeyHelper"], "fixture-only");
    let mut seeded = read()?;
    seeded["env"]["KEEP"] = "value".into();
    fs::write(&settings, serde_json::to_vec(&seeded)?)?;
    let actions = home.join("actions");
    for (failure, saved, observed) in [
        ("fail-files", "devbox personal\n", "apply-dotfiles\n"),
        ("fail-runtime", "base\n", "apply-dotfiles\n"),
        (
            "fail",
            "base\n",
            "apply-dotfiles\ninstall-runtimes\nconfigure-codex\nsync-agents\n",
        ),
    ] {
        let flag = home.join(failure);
        fs::write(&flag, "")?;
        fs::write(&actions, "")?;
        switch(false, 1)?;
        assert_eq!(fs::read_to_string(&actions)?, observed);
        assert_eq!(fs::read_to_string(config.join("profile"))?, saved);
        assert_eq!(fs::read_to_string(&gateway)?, original);
        assert_eq!(read()?["env"]["KEEP"], "value");
        fs::remove_file(flag)?;
    }
    switch(false, 0)?;
    assert_eq!(fs::read_to_string(&gateway)?, original);
    let clean = read()?;
    assert!(clean.get("apiKeyHelper").is_none());
    assert!(clean["env"].get("ANTHROPIC_BASE_URL").is_none());
    assert!(clean["env"].get("ENABLE_CLAUDEAI_MCP_SERVERS").is_none());
    assert_eq!(clean["localPreference"], "keep");
    assert_eq!(clean["env"]["KEEP"], "value");
    switch(true, 0)?;
    fs::write(&gateway, original.replace("fixture-only", "changed"))?;
    assert!(switch(false, 0)?.contains("Kept modified or unverified Claude gateway"));
    assert_eq!(read()?["apiKeyHelper"], "fixture-only");
    switch(true, 0)?;
    fs::write(
        config.join("claude-settings.json"),
        r#"{"apiKeyHelper":"changed","env":{"ENABLE_CLAUDEAI_MCP_SERVERS":"false"}}"#,
    )?;
    fs::remove_file(config.join("agent-source"))?;
    assert!(switch(false, 0)?.contains("Kept modified or unverified Claude MCP"));
    let local = read()?;
    assert_eq!(local["env"]["ENABLE_CLAUDEAI_MCP_SERVERS"], "false");
    assert_eq!(local["env"]["ANTHROPIC_BASE_URL"], "https://example.test");
    Ok(())
}

fn maintain_after_writer_releases_lock(
    home: &std::path::Path,
    bin: &std::path::Path,
    repo: &std::path::Path,
) -> io::Result<()> {
    use std::{io::BufRead, process::Stdio, sync::mpsc, time::Duration};
    use wait_timeout::ChildExt;
    let lock = dotfiles::Transaction::begin(home, &["plan", "apply"].map(String::from))?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
        .current_dir(repo)
        .env_clear()
        .env("HOME", home)
        .env("PATH", bin)
        .env("CODEX_HOME", home.join("custom-codex"))
        .arg("maintain")
        .stderr(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    let stderr = child.stderr.take().unwrap();
    let (signal, waiting) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut messages = Vec::new();
        for line in io::BufReader::new(stderr).lines().map_while(Result::ok) {
            if line.contains("waiting up to 15 minutes") {
                let _ = signal.send(());
            }
            messages.push(line);
        }
        messages
    });
    let notified = waiting.recv_timeout(Duration::from_secs(10));
    let unchanged = fs::read(home.join("actions"));
    drop(lock);
    let Some(status) = child.wait_timeout(Duration::from_secs(30))? else {
        let _ = child.kill();
        child.wait()?;
        panic!("maintenance failed to finish after lock release");
    };
    let messages = reader.join().unwrap();
    assert!(notified.is_ok() && status.success(), "{messages:?}");
    assert!(unchanged?.is_empty());
    Ok(())
}
