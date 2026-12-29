#![cfg(target_os = "macos")]

#[path = "../src/darwin/xcode/fixture.rs"]
mod fixture;
use fixture::fixture;
use std::{fs, io, process::Command};

fn command(dir: &tempfile::TempDir) -> Command {
    let home = dir.path();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dotfiles"));
    cmd.env_clear()
        .current_dir(home)
        .env("HOME", home)
        .env("PATH", home.join("bin"))
        .env("DOTFILES_XCODE_FILE", home.join("pin"))
        .args(["darwin", "check", "xcode"]);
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
        let out = command(&dir).output()?;
        assert_eq!(out.status.code(), Some(status), "{out:?}");
        let stream = if status == 0 { out.stdout } else { out.stderr };
        assert!(String::from_utf8_lossy(&stream).contains(message));
        assert_eq!(fs::read_to_string(home.join("log"))?, "installed\n");
    }
    Ok(())
}
