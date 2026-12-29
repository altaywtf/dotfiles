#![cfg(target_os = "macos")]

use std::{
    fs,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
};

const PIN: &str = r#"{"version":1,"release":"27.3","build":"27C47"}"#;
const RELEASE: &str = "27.3 (27C47) [Apple Silicon]";

fn fixture() -> io::Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    fs::create_dir(home.join("bin"))?;
    fs::write(home.join("pin"), PIN)?;
    fs::write(home.join("installed"), "")?;
    fs::write(home.join("list"), RELEASE)?;
    for (name, script) in [
        (
            "brew",
            r#"
test "$*" = --prefix
echo brew >> "$HOME/log"
echo "${PREFIX:-$HOME}"
"#,
        ),
        (
            "xcodes",
            r#"
test "$NO_COLOR" = 1
echo "$*" >> "$HOME/log"
case "$1" in
  installed|list) /bin/cat "$HOME/$1" ;;
  install)
    IFS= read -r response || exit 24
    test "$response" = fixture-input || exit 25
    echo 'input received'
    if test -n "${FAIL_INSTALL:-}"; then exit 23; fi
    echo "${DOWNLOADED:-27.3 (27C47) [Universal]}" > "$HOME/installed" ;;
  *) exit 26 ;;
esac
"#,
        ),
        (
            "sudo",
            r#"
test "$1" = -n
echo "$*" >> "$HOME/log"
case "$2" in
  "$HOME/bin/xcodes")
    if test -n "${REFUSE:-}"; then exit 17; fi
    echo "${SELECTED:-27.3 (27C47) [Universal] (Selected)}" > "$HOME/installed" ;;
  /usr/bin/xcodebuild) test "$*" = '-n /usr/bin/xcodebuild -license accept' ;;
  *) exit 27 ;;
esac
"#,
        ),
    ] {
        let path = home.join("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{script}"))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(dir)
}

fn command(dir: &tempfile::TempDir, action: &str) -> Command {
    let home = dir.path();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dotfiles"));
    cmd.env_clear()
        .current_dir(home)
        .env("HOME", home)
        .env("PATH", home.join("bin"))
        .env("DOTFILES_XCODE_FILE", home.join("pin"))
        .args(["darwin", action, "xcode"]);
    cmd
}

#[test]
fn check_only_reads_the_installed_catalog_and_honors_the_override() -> io::Result<()> {
    let dir = fixture()?;
    let home = dir.path();
    for (row, status, message) in [
        (
            "27.3 (27C47) [Intel] (Selected)\t/Applications/Xcode.app",
            0,
            "Xcode 27.3 (27C47) matches the pin",
        ),
        (
            "27.3 (27C48) [Universal] (Selected)",
            1,
            "selected Xcode is 27.3 (27C48); pin is 27.3 (27C47)",
        ),
        (
            "27.2 (27C47) [Universal] (Selected)",
            1,
            "selected Xcode is 27.2 (27C47); pin is 27.3 (27C47)",
        ),
        (
            "27.3 (27C47) [Universal] (Installed)\t/Applications/(Selected)",
            1,
            "no Xcode is selected; Xcode 27.3 (27C47) is installed at \"/Applications/(Selected)\";",
        ),
        (
            "27.3 (27C47) [Universal] (Installed)",
            1,
            "no Xcode is selected; Xcode 27.3 (27C47) is installed;",
        ),
        (
            "27.3 (27C48) [Universal] (Installed)\t/Applications/Xcode.app",
            1,
            "no Xcode is selected; run mise run xcode:install",
        ),
        (
            "27.3 (27C47) [Universal] (Selected)\n27.2 (27C46) [Intel] (Selected)",
            1,
            "multiple selected",
        ),
    ] {
        fs::write(home.join("installed"), row)?;
        fs::write(home.join("log"), "")?;
        let out = command(&dir, "check").output()?;
        assert_eq!(out.status.code(), Some(status), "{out:?}");
        let stream = if status == 0 { out.stdout } else { out.stderr };
        assert!(String::from_utf8_lossy(&stream).contains(message));
        assert_eq!(fs::read_to_string(home.join("log"))?, "installed\n");
    }
    Ok(())
}

fn install(cmd: &mut Command) -> io::Result<std::process::Output> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(b"fixture-input\n")?;
    child.wait_with_output()
}

#[test]
fn install_verifies_download_and_selection_and_repeat_skips_mutations() -> io::Result<()> {
    let dir = fixture()?;
    let home = dir.path();
    let out = install(&mut command(&dir, "apply"))?;
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_to_string(home.join("log"))?,
        format!(
            "brew\ninstalled\nlist\ninstall 27.3 --update --experimental-unxip --no-superuser --no-color\ninstalled\n-n {}/bin/xcodes select --no-color 27.3\ninstalled\n-n /usr/bin/xcodebuild -license accept\n",
            home.display()
        )
    );
    fs::write(home.join("log"), "")?;
    assert!(command(&dir, "apply").status()?.success());
    assert_eq!(fs::read_to_string(home.join("log"))?, "brew\ninstalled\n");
    Ok(())
}

#[test]
fn reject_foreign_prefix_before_any_xcodes_command() -> io::Result<()> {
    let dir = fixture()?;
    assert_ne!(
        rustix::process::getuid().as_raw(),
        0,
        "use an isolated non-root account"
    );
    let out = command(&dir, "apply").env("PREFIX", "/").output()?;
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("prefix owner"));
    assert_eq!(fs::read_to_string(dir.path().join("log"))?, "brew\n");
    Ok(())
}

#[test]
fn stop_before_install_for_invalid_pins_prereleases_and_wrong_builds() -> io::Result<()> {
    let dir = fixture()?;
    let home = dir.path();
    for list in [
        "27.3 Beta 6 (27C47) [Intel]\n27.3 Release Candidate (27C47) [Intel]\n27.3 GM (27C47) [Intel]",
        "27.3 (27C48) [Apple Silicon]",
    ] {
        fs::write(home.join("list"), list)?;
        fs::write(home.join("log"), "")?;
        assert_eq!(command(&dir, "apply").output()?.status.code(), Some(1));
        assert_eq!(
            fs::read_to_string(home.join("log"))?,
            "brew\ninstalled\nlist\n"
        );
    }
    fs::write(home.join("log"), "")?;
    for invalid in [
        PIN.replace("27.3", "--help"),
        PIN.replace("27C47", ""),
        PIN.replace(":1", ":2"),
    ] {
        fs::write(home.join("pin"), invalid)?;
        assert_eq!(command(&dir, "apply").output()?.status.code(), Some(1));
    }
    assert_eq!(fs::read_to_string(home.join("log"))?, "");
    Ok(())
}

#[test]
fn preserve_install_and_sudo_errors_and_stop_on_drift() -> io::Result<()> {
    let dir = fixture()?;
    let home = dir.path();
    let out = install(command(&dir, "apply").env("FAIL_INSTALL", "1"))?;
    assert_eq!(out.status.code(), Some(23));
    assert!(String::from_utf8_lossy(&out.stdout).contains("input received"));
    assert!(String::from_utf8_lossy(&out.stderr).contains("xcodes install exited 23"));
    let out = install(command(&dir, "apply").env("DOWNLOADED", "27.3 (27C48) [Universal]"))?;
    assert_eq!(out.status.code(), Some(1));
    assert!(!fs::read_to_string(home.join("log"))?.contains(" select "));
    fs::write(home.join("installed"), RELEASE)?;
    let out = command(&dir, "apply").env("REFUSE", "1").output()?;
    assert_eq!(out.status.code(), Some(17));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("SUDO_AGE_CIPHERTEXT_FILE"));
    assert!(String::from_utf8_lossy(&out.stderr).contains(&format!(
        "run `sudo {}/bin/xcodes select --no-color 27.3` in a terminal",
        home.display()
    )));
    let out = command(&dir, "apply")
        .env("SELECTED", "27.3 (27C48) [Intel] (Selected)")
        .output()?;
    assert_eq!(out.status.code(), Some(1));
    assert!(!fs::read_to_string(home.join("log"))?.contains("-license"));
    Ok(())
}

#[test]
fn headless_config_errors_do_not_fall_back_to_sudo() -> io::Result<()> {
    let dir = fixture()?;
    let home = dir.path();
    fs::write(home.join("installed"), RELEASE)?;
    let config = home.join("devbox.env");
    fs::write(&config, "DEVBOX_USER=fixture\n")?;
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600))?;
    let apply = || {
        command(&dir, "apply")
            .env("DEVBOX_CONFIG", &config)
            .env("REFUSE", "1")
            .output()
    };
    let out = apply()?;
    assert_eq!(out.status.code(), Some(17));
    assert!(String::from_utf8_lossy(&out.stderr).contains(&format!(
        "run `sudo {}/bin/xcodes select --no-color 27.3` in a terminal",
        home.display()
    )));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("SUDO_AGE_CIPHERTEXT_FILE"));
    fs::write(home.join("log"), "")?;
    fs::write(&config, "SUDO_AGE_CIPHERTEXT_FILE=$HOME/missing-fixture\n")?;
    let out = apply()?;
    assert_eq!(out.status.code(), Some(1));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("missing-fixture"));
    assert_eq!(fs::read_to_string(home.join("log"))?, "brew\ninstalled\n");
    Ok(())
}
