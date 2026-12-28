#![cfg(target_os = "macos")]

use std::{fs, io, os::unix::fs::symlink, process::Command};

#[test]
fn checks_are_read_only_and_font_conflicts_survive_apply() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let run = |action: &str, component: &str| {
        Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .env("HOME", home)
            .env("https_proxy", "http://127.0.0.1:1")
            .args(["darwin", action, component])
            .output()
    };
    for item in ["openmono", "browse", "slopwake"] {
        assert_eq!(run("check", item)?.status.code(), Some(1));
    }
    assert_eq!(fs::read_dir(home)?.count(), 0);
    let fonts = home.join("Library/Fonts");
    fs::create_dir_all(&fonts)?;
    let path = fonts.join("OpenMonoNerd-Regular.ttf");
    fs::write(&path, "local")?;
    let result = run("apply", "openmono")?;
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("move it aside"));
    assert_eq!(fs::read_to_string(&path)?, "local");
    fs::remove_file(&path)?;
    symlink("missing", &path)?;
    assert!(!run("apply", "openmono")?.status.success());
    assert_eq!(fs::read_link(path)?, std::path::Path::new("missing"));
    Ok(())
}
