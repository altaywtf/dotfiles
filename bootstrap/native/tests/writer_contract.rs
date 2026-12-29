#![cfg(feature = "test-chezmoi")]

use std::os::unix::fs::{PermissionsExt, symlink};
use std::{env, fs, process::Command};

#[test]
fn base_writer_uses_the_installed_pin_even_with_a_stale_shim() -> std::io::Result<()> {
    let tmp = tempfile::Builder::new()
        .prefix("writer parity ")
        .tempdir()?;
    let home = tmp.path().canonicalize()?;
    let bin = home.join("bin");
    fs::create_dir(&bin)?;
    let renderer = env::split_paths(&env::var_os("PATH").unwrap())
        .map(|dir| dir.join("chezmoi"))
        .find(|path| path.is_file())
        .expect("test-chezmoi requires chezmoi on PATH");
    symlink(renderer.canonicalize()?, home.join("pinned chezmoi"))?;
    for (name, script) in [
        (
            "mise",
            r#"printf '%s\n' "$@" >> "$HOME/calls"
printf '%s\n' "$HOME/pinned chezmoi""#,
        ),
        ("chezmoi", r#"echo stale >> "$HOME/calls"; exit 1"#),
    ] {
        let path = bin.join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{script}\n"))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
        .current_dir("../..")
        .env_clear()
        .env("HOME", &home)
        .env("PATH", &bin)
        .args(["files", "apply", "base"])
        .output()?;
    let pins: toml::Value =
        toml::from_str(include_str!("../../../chezmoi/.chezmoitemplates/mise.toml")).unwrap();
    let version = pins["tools"]["chezmoi"].as_str().unwrap();
    assert_eq!(
        fs::read_to_string(home.join("calls"))?,
        format!("--no-config\nwhich\nchezmoi\n--tool\nchezmoi@{version}\n")
    );
    assert!(output.status.success(), "{output:?}");
    assert!(home.join(".config/mise/config.toml").is_file());
    Ok(())
}
