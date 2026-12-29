use std::{
    fs,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
};

#[path = "fixture.rs"]
mod fixture;
use fixture::{PIN, RELEASE, fixture};

// Intercept the fixed system path only in the unit-test binary. No PATH override
// or runtime test switch can redirect the installed command.
pub(super) fn fake_sudo(cmd: &Command) -> io::Result<std::process::ExitStatus> {
    assert_eq!(cmd.get_program(), "/usr/bin/sudo");
    for key in [
        "SUDO_ASKPASS",
        "SUDO_PASSWORD_AGE",
        "SUDO_AGE_BIN",
        "SUDO_AGE_IDENTITY_FILE",
        "SUDO_AGE_CIPHERTEXT_FILE",
    ] {
        assert!(
            cmd.get_envs()
                .any(|(name, value)| name == key && value.is_none()),
            "inherited {key}"
        );
    }
    Command::new(std::env::current_dir()?.join("bin/sudo"))
        .args(cmd.get_args())
        .status()
}

#[test]
fn apply_fixture_entry() {
    if std::env::var_os("XCODE_FIXTURE").is_none() {
        return;
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    assert_eq!(
        std::env::var_os("PATH").unwrap(),
        home.join("bin").as_os_str()
    );
    match super::super::run(&home, &["apply".into(), "xcode".into()]) {
        Ok(message) => println!("{message}"),
        Err((code, message)) => {
            eprintln!("{message}");
            std::process::exit(code.into());
        }
    }
}

fn command(dir: &tempfile::TempDir) -> Command {
    let home = dir.path();
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.env_clear()
        .current_dir(home)
        .env("HOME", home)
        .env("PATH", home.join("bin"))
        .env("DOTFILES_XCODE_FILE", home.join("pin"))
        .env("XCODE_FIXTURE", "1")
        .args([
            "--exact",
            "darwin::xcode::apply_tests::apply_fixture_entry",
            "--nocapture",
        ]);
    cmd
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
    let out = install(&mut command(&dir))?;
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_to_string(home.join("log"))?,
        format!(
            "brew\ninstalled\nlist\ninstall 27.3 --update --experimental-unxip --no-superuser --no-color\ninstalled\n-n {}/bin/xcodes select --no-color 27.3\ninstalled\n-n /usr/bin/xcodebuild -license accept\n",
            home.display()
        )
    );
    fs::write(home.join("log"), "")?;
    assert!(command(&dir).status()?.success());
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
    let out = command(&dir).env("PREFIX", "/").output()?;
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
        assert_eq!(command(&dir).output()?.status.code(), Some(1));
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
        assert_eq!(command(&dir).output()?.status.code(), Some(1));
    }
    assert_eq!(fs::read_to_string(home.join("log"))?, "");
    Ok(())
}

#[test]
fn preserve_install_and_sudo_errors_and_stop_on_drift() -> io::Result<()> {
    let dir = fixture()?;
    let home = dir.path();
    let out = install(command(&dir).env("FAIL_INSTALL", "1"))?;
    assert_eq!(out.status.code(), Some(23));
    assert!(String::from_utf8_lossy(&out.stdout).contains("input received"));
    assert!(String::from_utf8_lossy(&out.stderr).contains("xcodes install exited 23"));
    let out = install(command(&dir).env("DOWNLOADED", "27.3 (27C48) [Universal]"))?;
    assert_eq!(out.status.code(), Some(1));
    assert!(!fs::read_to_string(home.join("log"))?.contains(" select "));
    fs::write(home.join("installed"), RELEASE)?;
    let out = command(&dir).env("REFUSE", "1").output()?;
    assert_eq!(out.status.code(), Some(17));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("SUDO_AGE_CIPHERTEXT_FILE"));
    assert!(String::from_utf8_lossy(&out.stderr).contains(&format!(
        "run `sudo {}/bin/xcodes select --no-color 27.3` in a terminal",
        home.display()
    )));
    let out = command(&dir)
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
        command(&dir)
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
