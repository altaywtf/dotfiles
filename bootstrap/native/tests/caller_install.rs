//! Verify the saved-profile repair path without installing any runtime or starting services.
#![cfg(feature = "test-chezmoi")]
use std::{env, fs, io, os::unix::fs::MetadataExt, path::Path, process::Command};
#[path = "support/script.rs"]
mod script;
use script::executable;

#[test]
fn maintenance_preserves_logins_and_stops_at_the_first_failed_step() -> io::Result<()> {
    let tmp = tempfile::Builder::new()
        .prefix("profile owner ")
        .tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = home.join("checkout");
    let bin = home.join("bin");
    let profile = home.join(".config/dotfiles/profile");
    let auth = home.join(".codex/auth.json");
    let config = home.join(".config/topgrade.toml");
    let source = repo.join("chezmoi");
    for dir in [
        &bin,
        profile.parent().unwrap(),
        auth.parent().unwrap(),
        &source.join(".chezmoitemplates"),
        &source.join("private_dot_config/mise"),
    ] {
        fs::create_dir_all(dir)?;
    }
    // A macOS devbox would apply real photo policy. Base has no host actions.
    let saved = if cfg!(target_os = "macos") {
        "base personal"
    } else {
        "devbox personal"
    };
    fs::write(&profile, format!("{saved}\n"))?;
    fs::write(&auth, r#"{"fixture":"signed-in"}"#)?;
    let original = (profile.metadata()?.ino(), auth.metadata()?.ino());
    fs::write(&config, "[misc]\nno_self_update = true\n")?;
    fs::copy(
        "../../chezmoi/private_dot_config/topgrade.toml.tmpl",
        source.join("private_dot_config/topgrade.toml.tmpl"),
    )?;
    fs::copy(
        "../../chezmoi/.chezmoitemplates/mise.toml",
        source.join(".chezmoitemplates/mise.toml"),
    )?;
    fs::copy(
        source.join(".chezmoitemplates/mise.toml"),
        source.join("private_dot_config/mise/config.toml"),
    )?;
    let renderer = env::split_paths(&env::var_os("PATH").unwrap())
        .map(|d| d.join("chezmoi"))
        .find(|p| p.is_file())
        .unwrap()
        .canonicalize()?;
    executable(
        &bin.join("mise"),
        r#"#!/bin/sh
set -eu
case "$*" in
    '--no-config which chezmoi --tool chezmoi@'*) echo "$HOME/bin/render";;
    'where '*) exit 1;;
    install) echo "install $MISE_ENV" >> "$HOME/actions"; exit 19;;
    *) echo "unexpected $*" >> "$HOME/actions"; exit 91;;
esac
"#,
    )?;
    executable(
        &bin.join("render"),
        r#"#!/bin/sh
set -eu
case "$*" in
    *' --force apply')
        echo apply >> "$HOME/actions"
        test ! -f "$HOME/fail" || exit 19;;
esac
exec "$RENDERER" "$@"
"#,
    )?;
    #[cfg(target_os = "macos")]
    {
        fs::create_dir(repo.join("homebrew"))?;
        fs::write(repo.join("homebrew/Brewfile"), "brew \"git\"\n")?;
        executable(
            &bin.join("brew"),
            r#"#!/bin/sh
set -eu
test "$HOMEBREW_BUNDLE_DOTFILES_PROFILE" = 'base personal'
test "$*" = "bundle check --no-upgrade --file $PWD/homebrew/Brewfile"
echo brew >> "$HOME/actions"
"#,
        )?;
    }
    let actions = home.join("actions");
    let invoke = |args: &[&str], code, expected: &str| -> io::Result<String> {
        fs::write(&actions, "")?;
        let out = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .current_dir(&repo)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &bin)
            .env("RENDERER", &renderer)
            .env("DOTFILES_PROFILE", "base")
            .args(args)
            .output()?;
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        assert_eq!(fs::read_to_string(&actions)?, expected, "{out:?}");
        assert_eq!(fs::read_to_string(&profile)?, format!("{saved}\n"));
        assert_eq!(fs::read_to_string(&auth)?, r#"{"fixture":"signed-in"}"#);
        assert_eq!(
            (profile.metadata()?.ino(), auth.metadata()?.ino()),
            original
        );
        assert!(!home.join(".dotfiles-profile.lock").try_exists()?);
        Ok(String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let check_config = |path: &Path| -> io::Result<()> {
        let data: toml::Table = fs::read_to_string(path)?.parse().unwrap();
        assert!(data["misc"].get("no_self_update").is_none());
        assert_eq!(
            data["commands"]["Managed dotfiles"].as_str(),
            Some(format!("\"{}/dotfiles\" converge", repo.display()).as_str())
        );
        Ok(())
    };
    let files = if cfg!(target_os = "macos") {
        "brew\napply\n"
    } else {
        "apply\n"
    };
    invoke(&["maintain", "--profile", saved], 2, "")?;
    fs::write(home.join("fail"), "")?;
    assert!(invoke(&["maintain"], 1, files)?.contains("chezmoi apply failed"));
    assert_eq!(fs::read(&config)?, b"[misc]\nno_self_update = true\n");
    fs::remove_file(home.join("fail"))?;
    let steps = format!("{files}install {}\n", saved.replace(' ', ","));
    assert!(invoke(&["maintain"], 1, &steps)?.contains("mise install failed"));
    check_config(&config)?;
    for args in [
        &["files", "apply", "--profile", saved][..],
        &["files", "apply"],
    ] {
        fs::remove_file(&config)?;
        invoke(args, 0, "apply\n")?;
        check_config(&config)?;
    }
    // Exercise the update phase independently, without provisioning the runtime layer.
    fs::create_dir(repo.join("agents"))?;
    fs::write(
        repo.join("agents/layers.json"),
        r#"{"base":{},"devbox":{},"workstation":{},"personal":{}}"#,
    )?;
    executable(&bin.join("codex"), "#!/bin/sh\nexit 91\n")?;
    executable(
        &bin.join("recall"),
        "#!/bin/sh\necho \"$*\" >> \"$HOME/actions\"\n",
    )?;
    invoke(
        &["agents", "sync", "--profile", saved, "--update"],
        0,
        "skill codex --install\n",
    )?;
    Ok(())
}
