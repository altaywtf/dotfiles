use std::{
    ffi::OsStr,
    fs, io,
    os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
    },
    path::Path,
    process::Command,
};

fn invoke(home: &Path, args: &[&str], profile: Option<&OsStr>, code: i32) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dotfiles"));
    cmd.current_dir("../..")
        .env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .env("DOTFILES_TEMPORARY_SOURCE", "1")
        .env("DOTFILES_PROFILE_FILE", home.join("alternate"))
        .args(args);
    if let Some(value) = profile {
        cmd.env("DOTFILES_PROFILE", value);
    }
    let out = cmd.output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(code),
        "{args:?} {profile:?} {out:?}"
    );
    String::from_utf8(out.stderr).unwrap()
}

fn fixture() -> io::Result<tempfile::TempDir> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    fs::create_dir_all(home.join(".config/dotfiles"))?;
    fs::write(home.join("alternate"), "devbox personal\n")?;
    for (name, body) in [
        (
            "mise",
            r#"test "$1 $2 $3" = '--no-config which chezmoi'
if [ -f "$HOME/race" ]; then printf 'base personal\n' > "$HOME/.config/dotfiles/profile"; fi
echo "$HOME/renderer""#,
        ),
        // Inspect the selection, then stop before any rendering or installation.
        (
            "renderer",
            r#"test "$5" = --override-data
printf '%s\n' "$6" > "$HOME/observed"
exit 28"#,
        ),
    ] {
        let file = home.join(name);
        fs::write(&file, format!("#!/bin/sh\nset -eu\n{body}\n"))?;
        fs::set_permissions(file, fs::Permissions::from_mode(0o700))?;
    }
    Ok(tmp)
}

#[test]
fn only_direct_first_run_files_commands_accept_the_environment_default() -> io::Result<()> {
    for (args, env, saved, personal, devbox) in [
        (
            &["files", "diff"][..],
            Some("devbox personal"),
            None,
            true,
            true,
        ),
        (
            &["files", "apply"],
            Some("base personal"),
            None,
            true,
            false,
        ),
        (&["files", "diff"], None, None, false, false),
        (
            &["files", "diff", "--profile", "base personal"],
            Some("invalid"),
            None,
            true,
            false,
        ),
        (
            &["files", "apply", "base"],
            Some("devbox"),
            None,
            false,
            false,
        ),
        (&["files", "diff"], Some(""), Some("devbox"), false, true),
        (
            &["files", "apply"],
            Some("invalid"),
            Some("base personal"),
            true,
            false,
        ),
        (
            &["files", "diff", "base"],
            Some("invalid"),
            Some("devbox"),
            false,
            false,
        ),
        (&["files", "check"], Some("devbox"), None, false, false),
        (&["files", "verify"], Some("devbox"), None, false, false),
        (&["diff"], Some("devbox"), None, false, false),
        (&["apply"], Some("devbox"), None, false, false),
    ] {
        let tmp = fixture()?;
        let home = tmp.path().canonicalize()?;
        let marker = home.join(".config/dotfiles/profile");
        if let Some(name) = saved {
            fs::write(&marker, format!("{name}\n"))?;
        }
        invoke(&home, args, env.map(OsStr::new), 1);
        let data: serde_json::Value = serde_json::from_slice(&fs::read(home.join("observed"))?)?;
        assert_eq!(data["profile"]["personal"], personal, "{args:?}");
        assert_eq!(data["profile"]["devbox"], devbox, "{args:?}");
        if args.contains(&"apply") {
            assert_eq!(
                fs::read_to_string(marker)?.trim(),
                if personal { "base personal" } else { "base" }
            );
        } else {
            assert_eq!(
                fs::read_to_string(marker).ok().as_deref().map(str::trim),
                saved
            );
        }
        assert_eq!(
            fs::read_to_string(home.join("alternate"))?,
            "devbox personal\n"
        );
    }
    Ok(())
}

#[test]
fn unsafe_or_changing_state_stops_before_the_environment_can_select_files() -> io::Result<()> {
    for action in ["diff", "apply"] {
        let tmp = fixture()?;
        let home = tmp.path().canonicalize()?;
        let marker = home.join(".config/dotfiles/profile");
        let args = ["files", action];
        for invalid in [
            OsStr::new(""),
            OsStr::new("base --personal"),
            OsStr::new("invalid"),
            OsStr::new("base\n"),
            OsStr::from_bytes(b"\xff"),
        ] {
            invoke(&home, &args, Some(invalid), 2);
        }
        assert!(!marker.try_exists()?);
        symlink(home.join("missing"), &marker)?;
        invoke(&home, &args, Some(OsStr::new("invalid")), 3);
        fs::remove_file(&marker)?;
        fs::write(home.join("race"), "")?;
        let error = invoke(&home, &args, Some(OsStr::new("base personal")), 3);
        assert!(error.contains("profile changed"), "{error}");
        assert!(!home.join("observed").try_exists()?);
        assert_eq!(fs::read_to_string(marker)?, "base personal\n");
    }
    Ok(())
}
