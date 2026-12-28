use crate::{Selection, clients::capture};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Error},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Deserialize)]
struct Pin {
    version: u8,
    release: String,
    build: String,
}

fn selected(pin: &Pin, catalog: &str) -> bool {
    if pin.version != 1 || pin.release.trim().is_empty() || pin.build.trim().is_empty() {
        return false;
    }
    let expected = format!("{} ({}) ", pin.release, pin.build);
    catalog
        .lines()
        .filter_map(|line| line.split('\t').next())
        .map(str::trim)
        .find(|line| line.contains("(Selected)"))
        .and_then(|line| line.strip_prefix(&expected))
        .is_some_and(|suffix| {
            ["[Apple Silicon]", "[Intel]", "[Universal]"]
                .iter()
                .any(|arch| suffix.starts_with(arch))
        })
}

fn power(text: &str) -> bool {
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

fn disabled(text: &str) -> bool {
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

fn defaults(repo: &Path, baseline: &str) -> io::Result<()> {
    if output(Command::new("mise").arg("-C").arg(repo).args([
        "-E",
        baseline,
        "bootstrap",
        "macos",
        "defaults",
        "status",
        "--missing",
    ]))?
    .trim()
    .is_empty()
    {
        return Err(Error::other(format!("mise loaded no {baseline} settings")));
    }
    Ok(())
}

pub(crate) fn check_host(
    repo: &Path,
    home: &Path,
    profile: Selection,
    desktop: bool,
) -> io::Result<()> {
    let path = env::var_os("DOTFILES_XCODE_FILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.join("chezmoi/.chezmoidata/xcode.json"));
    let pin: Pin = serde_json::from_slice(&fs::read(path)?)?;
    if !selected(
        &pin,
        &output(Command::new("xcodes").env("NO_COLOR", "1").arg("installed"))?,
    ) {
        return Err(Error::other(format!(
            "Select Xcode {} ({})",
            pin.release, pin.build
        )));
    }
    if profile.facts().devbox {
        if !power(&output(
            Command::new("/usr/bin/pmset").args(["-g", "custom"]),
        )?) {
            return Err(Error::other("Plugged-in power policy drift detected"));
        }
        let uid = rustix::process::getuid().as_raw();
        if uid == 0
            || !disabled(&output(
                Command::new("/bin/launchctl").args(["print-disabled", &format!("gui/{uid}")]),
            )?)
        {
            return Err(Error::other(
                "Photos analysis policy drift: run ./dotfiles apply",
            ));
        }
    }
    if env::var_os("DOTFILES_SKIP_SPOTLIGHT_CHECK").is_some_and(|v| v == "1") {
        eprintln!("skipped Spotlight check (DOTFILES_SKIP_SPOTLIGHT_CHECK=1)");
    } else {
        defaults(repo, "spotlight")?;
    }
    if desktop {
        defaults(repo, "desktop")?;
        if !wallpaper(
            &home.join("Library/Application Support/com.apple.wallpaper/Store/Index.plist"),
        )? {
            return Err(Error::other("desktop wallpaper is not black"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn require_selected_build_and_ac_policy() {
        let pin = Pin {
            version: 1,
            release: "27.3".into(),
            build: "27C47".into(),
        };
        assert!(selected(
            &pin,
            "27.3 (27C47) [Apple Silicon] (Selected)\t/Applications/Xcode.app"
        ));
        assert!(!selected(&pin, "27.3 (27C48) [Universal] (Selected)"));
        assert!(!selected(&pin, "27.3 (27C47) [Universal] (Installed)"));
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
