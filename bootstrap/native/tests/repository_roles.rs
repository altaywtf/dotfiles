//! Observe the actual login commands for each human selection.
use dotfiles::Transaction;
use std::{env, fs, io, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn role_probes_match_the_installed_tools() -> io::Result<()> {
    if let Ok(selection) = env::var("DOTFILES_TEST_PROBE_SELECTION") {
        return observe_selection(&selection);
    }
    // Child processes isolate DOTFILES_ZSH_BIN without mutating the test runner.
    let tmp = tempfile::tempdir()?;
    let shell = tmp.path().canonicalize()?.join("zsh");
    fs::write(
        &shell,
        r#"#!/bin/sh
set -eu
printf '%s %s\n' "$1" "$2" >> "$HOME/commands"
if [ -f "$HOME/reject" ]; then
    read -r reject < "$HOME/reject"
    if [ "$2" = "$reject" ]; then exit 23; fi
fi
case "$2" in
  'mise where node'|'npm config get prefix') echo "$HOME/node" ;;
  'mise which node'|"npm exec --offline --call 'command -v node'") echo "$HOME/node/bin/node" ;;
  'npm root --global') echo "$HOME/node/lib/node_modules" ;;
  'gh auth status '*) echo 0 ;;
  'printf %s "$ANDROID_HOME"') echo "$HOME/android" ;;
  'command -v adb') echo "$HOME/android/platform-tools/adb" ;;
  'command -v emulator') echo "$HOME/android/emulator/emulator" ;;
  'command -v sdkmanager') echo "$HOME/android/cmdline-tools/latest/bin/sdkmanager" ;;
esac
"#,
    )?;
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o700))?;
    let mut baseline = None;
    for selection in [
        "base",
        "base personal",
        "devbox",
        "devbox personal",
        "devbox managed",
        "workstation",
        "workstation personal",
    ] {
        if (selection.starts_with("workstation") && !cfg!(target_os = "macos"))
            || (selection == "devbox managed" && !cfg!(target_os = "linux"))
        {
            continue;
        }
        let out = Command::new(env::current_exe()?)
            .args([
                "--exact",
                "role_probes_match_the_installed_tools",
                "--nocapture",
            ])
            .env_clear()
            .env("HOME", tmp.path())
            .env("DOTFILES_ZSH_BIN", &shell)
            .env("DOTFILES_TEST_PROBE_SELECTION", selection)
            .output()?;
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "{selection}: {out:?}"
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        let common = stdout
            .lines()
            .find_map(|line| line.strip_prefix("common="))
            .unwrap();
        assert_eq!(
            baseline.get_or_insert_with(|| common.to_owned()),
            common,
            "{selection}"
        );
    }
    Ok(())
}

fn observe_selection(selection: &str) -> io::Result<()> {
    assert!(env::var_os("DOTFILES_ZSH_BIN").is_some());
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let args = format!("plan apply {}", selection.replace(' ', " --"));
    let mut tx = Transaction::begin(
        &home,
        &args.split(' ').map(String::from).collect::<Vec<_>>(),
    )?;
    tx.select_initial()?;
    fs::create_dir(home.join("android"))?;
    fs::create_dir_all(home.join("node/bin"))?;
    fs::copy("/bin/sh", home.join("node/bin/node"))?;
    let mac = cfg!(target_os = "macos");
    let devbox = selection.starts_with("devbox");
    let workstation = selection.starts_with("workstation");
    let personal = matches!(selection, "devbox personal" | "workstation personal");
    let prompt = r#"[[ "$PROMPT" == *"%n@%m"* && -d "$ZSH" ]]"#;
    for (command, expected) in [
        (
            r#"[[ "$COLORTERM" = truecolor ]]"#,
            "interactive zsh does not set COLORTERM=truecolor for Ghostty SSH sessions",
        ),
        (
            prompt,
            "devbox shells do not show user@host in PROMPT with oh-my-zsh installed",
        ),
    ] {
        if command == prompt && !devbox {
            continue;
        }
        fs::write(home.join("reject"), format!("{command}\n"))?;
        assert_eq!(tx.check_shell().unwrap_err().to_string(), expected);
        fs::remove_file(home.join("reject"))?;
        fs::write(home.join("commands"), "")?;
    }
    if mac && (devbox || workstation) {
        assert_eq!(
            tx.check_shell().unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let ghostty = home.join("Library/Application Support/com.mitchellh.ghostty/config");
        fs::create_dir_all(ghostty.parent().unwrap())?;
        fs::write(
            &ghostty,
            "# shell-integration-features = ssh-env,ssh-terminfo\n",
        )?;
        assert_eq!(
            tx.check_shell().unwrap_err().to_string(),
            "Ghostty SSH integration is not configured"
        );
        fs::write(
            ghostty,
            "shell-integration-features = ssh-env,ssh-terminfo\n",
        )?;
        fs::write(home.join("commands"), "")?;
    }
    tx.check_shell()?;
    let log = fs::read_to_string(home.join("commands"))?;
    let shared = personal && (mac || cfg!(target_arch = "x86_64"));
    let mut common = log.lines().map(String::from).collect::<Vec<_>>();
    for (command, expected) in [
        ("asc --version", mac && personal),
        ("crabbox --version", shared),
        ("putilator --version", shared),
        ("putio version", shared),
        ("opencode --version", devbox || workstation),
        ("grok --version", workstation),
        ("op --version", workstation),
        (
            "/Applications/OpenCode.app/Contents/Resources/opencode-cli --version",
            workstation,
        ),
        (
            "tailscale status --peers=false",
            matches!(
                selection,
                "devbox" | "devbox personal" | "workstation personal"
            ),
        ),
        ("xcodes version", mac && devbox),
    ] {
        let probe = format!("-lic {command}");
        assert_eq!(
            log.lines().filter(|line| *line == probe).count(),
            usize::from(expected),
            "{selection}: {command}"
        );
        common.retain(|line| line != &probe);
    }
    let remote = format!("-ic {prompt}");
    assert_eq!(
        common.iter().filter(|line| **line == remote).count(),
        usize::from(devbox)
    );
    common.retain(|line| line != &remote);
    println!("common={}", serde_json::to_string(&common).unwrap());
    Ok(())
}
