use crate::{Selection, clients::capture};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Error},
    path::Path,
    process::Command,
};

pub(super) fn power(text: &str) -> bool {
    let mut ac = false;
    let mut settings = BTreeMap::new();
    for line in text.lines() {
        if line.ends_with(':') && line.starts_with(char::is_alphabetic) {
            ac = line == "AC Power:";
        } else if ac {
            let mut fields = line.split_whitespace();
            if let (Some(key), Some(value)) = (fields.next(), fields.next()) {
                settings.insert(key, value);
            }
        }
    }
    ["sleep", "displaysleep", "disksleep"]
        .iter()
        .all(|k| settings.get(k) == Some(&"0"))
}

pub(super) fn disabled(text: &str) -> bool {
    text.lines().any(|line| {
        line.split_once("=>").is_some_and(|(service, value)| {
            service.trim() == "\"com.apple.photoanalysisd\""
                && matches!(value.trim(), "disabled" | "true")
        })
    })
}

fn output(command: &mut Command) -> io::Result<String> {
    let result = capture(command, "macOS check")?;
    if result.code != Some(0) {
        return Err(Error::other(format!(
            "{:?} check failed",
            command.get_program()
        )));
    }
    Ok(result.stdout)
}

fn wallpaper(index: &Path) -> io::Result<bool> {
    let extract = |field: &str| {
        output(
            Command::new("/usr/bin/plutil")
                .arg("-extract")
                .arg(format!(
                    "AllSpacesAndDisplays.Linked.Content.Choices.0.{field}"
                ))
                .args(["raw", "-o", "-"])
                .arg(index),
        )
    };
    if !index.try_exists()? || extract("Provider")?.trim() != "com.apple.wallpaper.choice.color" {
        return Ok(false);
    }
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("encoded");
    let plist = dir.path().join("configuration.plist");
    fs::write(&input, extract("Configuration")?)?;
    output(
        Command::new("/usr/bin/base64")
            .args(["-D", "-i"])
            .arg(input)
            .arg("-o")
            .arg(&plist),
    )?;
    let config = output(
        Command::new("/usr/bin/plutil")
            .args(["-convert", "json", "-o", "-"])
            .arg(plist),
    )?;
    let config: serde_json::Value = serde_json::from_str(&config)?;
    Ok(config["systemColor"]["black"].is_object())
}

fn defaults_command(repo: &Path, baseline: &str, check: bool) -> Command {
    let mut cmd = Command::new("mise");
    cmd.arg("-C")
        .arg(repo)
        .args(["-E", baseline, "bootstrap", "macos", "defaults"]);
    cmd.args(if check {
        ["status", "--missing"]
    } else {
        ["apply", "--yes"]
    });
    cmd
}

fn defaults(repo: &Path, baseline: &str) -> io::Result<()> {
    let reply = capture(
        &mut defaults_command(repo, baseline, true),
        "mise macOS defaults",
    )?;
    check_defaults_result(baseline, reply)
}

fn check_defaults_result(baseline: &str, reply: crate::clients::Reply) -> io::Result<()> {
    if reply.code != Some(0) {
        return Err(Error::other(format!(
            "{baseline} settings check failed; inspect with mise -E {baseline} bootstrap macos defaults status --missing: {}",
            reply.stderr.trim()
        )));
    }
    if reply.stdout.trim().is_empty() {
        return Err(Error::other(format!("mise loaded no {baseline} settings")));
    }
    Ok(())
}

fn install_wallpaper(source: &Path, index: &Path) -> io::Result<()> {
    use std::{io::Write, os::unix::fs::PermissionsExt};
    let parent = index.parent().unwrap();
    fs::create_dir_all(parent)?;
    let mut replacement = tempfile::NamedTempFile::new_in(parent)?;
    let contents = fs::read(source)?;
    replacement.write_all(&contents)?;
    replacement
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o644))?;
    if crate::checked(index, false)? {
        let old = fs::read(index)?;
        if old == contents {
            return Ok(());
        }
        let mut backup = tempfile::Builder::new()
            .prefix("Index.plist.backup.")
            .tempfile_in(parent)?;
        backup.write_all(&old)?;
        backup.as_file().sync_all()?;
        let (_, path) = backup.keep()?;
        eprintln!("Previous wallpaper saved to {}", path.display());
    }
    replacement.persist(index)?;
    Ok(())
}

pub(super) fn desktop(repo: &Path, home: &Path, check: bool) -> io::Result<()> {
    let index = home.join("Library/Application Support/com.apple.wallpaper/Store/Index.plist");
    if !check {
        let source = repo.join("bootstrap/darwin/assets/black-wallpaper.plist");
        output(Command::new("/usr/bin/plutil").arg("-lint").arg(&source))?;
        if !wallpaper(&source)? {
            return Err(Error::other("Invalid black wallpaper source"));
        }
        super::require(&mut defaults_command(repo, "desktop", false))?;
        install_wallpaper(&source, &index)?;
        for name in ["Dock", "Finder", "WallpaperAgent"] {
            let _ = capture(
                Command::new("/usr/bin/killall").arg(name),
                "desktop refresh",
            );
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    defaults(repo, "desktop")?;
    if !wallpaper(&index)? {
        return Err(Error::other("desktop wallpaper is not black"));
    }
    if !check {
        super::helium::default_browser()?;
    }
    Ok(())
}

pub(crate) fn check_host(
    repo: &Path,
    home: &Path,
    profile: Selection,
    check_desktop: bool,
) -> io::Result<()> {
    super::xcode::run(home, repo, true).map_err(|(_, message)| Error::other(message))?;
    if profile.facts().devbox {
        super::policy::power(true)?;
        super::policy::check_photos(profile)?;
    }
    if env::var_os("DOTFILES_SKIP_SPOTLIGHT_CHECK").is_some_and(|v| v == "1") {
        eprintln!("skipped Spotlight check (DOTFILES_SKIP_SPOTLIGHT_CHECK=1)");
    } else {
        defaults(repo, "spotlight")?;
    }
    if check_desktop {
        desktop(repo, home, true)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_previous_wallpaper_and_rejects_links() -> io::Result<()> {
        use std::os::unix::fs::{MetadataExt, symlink};
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("source");
        let store = dir.path().join("Store");
        let index = store.join("Index.plist");
        fs::create_dir(&store)?;
        fs::write(&source, "new")?;
        fs::write(&index, "previous")?;
        install_wallpaper(&source, &index)?;
        assert_eq!(fs::read_to_string(&index)?, "new");
        assert_eq!(index.metadata()?.mode() & 0o777, 0o644);
        install_wallpaper(&source, &index)?;
        let backup = fs::read_dir(&store)?.collect::<io::Result<Vec<_>>>()?;
        assert_eq!(backup.len(), 2);
        let backup = backup.iter().find(|e| e.path() != index).unwrap().path();
        assert_eq!(fs::read_to_string(&backup)?, "previous");
        assert_eq!(backup.metadata()?.mode() & 0o777, 0o600);
        fs::remove_file(&index)?;
        symlink(&backup, &index)?;
        assert!(install_wallpaper(&source, &index).is_err());
        assert!(index.is_symlink());
        Ok(())
    }

    #[test]
    fn defaults_need_a_loaded_baseline_and_successful_status() {
        for (code, stdout, valid) in [
            (Some(0), "indexing false", true),
            (Some(1), "indexing false", false),
            (None, "indexing false", false),
            (Some(0), " \n", false),
        ] {
            let reply = crate::clients::Reply {
                code,
                stdout: stdout.into(),
                stderr: String::new(),
            };
            assert_eq!(check_defaults_result("spotlight", reply).is_ok(), valid);
        }
    }

    #[test]
    fn delegates_only_selected_defaults_to_mise() {
        for (baseline, check, expected) in [
            ("desktop", false, "apply --yes"),
            ("desktop", true, "status --missing"),
            ("spotlight", true, "status --missing"),
        ] {
            let cmd = defaults_command(Path::new("/repo"), baseline, check);
            assert_eq!(cmd.get_program(), "mise");
            assert_eq!(
                cmd.get_args()
                    .map(|s| s.to_str().unwrap())
                    .collect::<Vec<_>>()
                    .join(" "),
                format!("-C /repo -E {baseline} bootstrap macos defaults {expected}")
            );
        }
    }

    #[test]
    fn desktop_requires_the_black_color_provider() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Index.plist");
        assert!(!wallpaper(&path)?);
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../darwin/assets/black-wallpaper.plist"),
            &path,
        )?;
        assert!(wallpaper(&path)?);
        output(
            Command::new("/usr/bin/plutil")
                .args([
                    "-replace",
                    "AllSpacesAndDisplays.Linked.Content.Choices.0.Provider",
                    "-string",
                    "other",
                ])
                .arg(&path),
        )?;
        assert!(!wallpaper(&path)?);
        Ok(())
    }
    #[test]
    fn require_ac_and_photos_policy() {
        assert!(power(
            "AC Power:\n sleep 0\n displaysleep 0\n disksleep 0\nBattery Power:\n sleep 5"
        ));
        assert!(!power(
            "Battery Power:\n sleep 0\nAC Power:\n displaysleep 0\n disksleep 0"
        ));
        assert!(disabled(" \"com.apple.photoanalysisd\" => disabled"));
        assert!(!disabled(" \"com.apple.photoanalysisd\" => enabled"));
    }
}
