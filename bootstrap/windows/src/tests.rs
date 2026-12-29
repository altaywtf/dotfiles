use super::*;
use std::cell::{Cell, RefCell};

#[path = "../tests/support/terminal.rs"]
mod scenario;

const PERSONAL: &str = "{ \"defaultProfile\": \"custom\" } // personal\r\n";
const SETTINGS: &str = "Microsoft/Windows Terminal/settings.json";
const PROFILE: &str = "Microsoft/Windows Terminal/Fragments/Dotfiles/terminal.json";

#[derive(Default)]
struct Fixture {
    registrations: RefCell<BTreeMap<String, PathBuf>>,
    downloads: Cell<usize>,
    extracted: RefCell<Vec<String>>,
    corrupt_archive: bool,
    corrupt_font: bool,
    interrupt: Cell<bool>,
    pending_fragment: Option<PathBuf>,
}

impl Windows for Fixture {
    fn download(&self, url: &str, archive: &Path) -> Result<()> {
        assert_eq!(url, pins()?.url);
        self.downloads.set(self.downloads.get() + 1);
        fs::write(
            archive,
            if self.corrupt_archive {
                "broken"
            } else {
                "zip"
            },
        )?;
        Ok(())
    }

    fn extract(&self, archive: &Path, stage: &Path, members: &[String]) -> Result<()> {
        assert_eq!(archive, stage.join("OpenMonoNerd.zip"));
        self.extracted.replace(members.to_owned());
        for member in members {
            let file = member
                .strip_prefix(&format!("{}/", pins()?.directory))
                .unwrap();
            let path = stage.join(member);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(
                path,
                if self.corrupt_font && file.ends_with("Regular.ttf") {
                    "bad"
                } else {
                    file
                },
            )?;
        }
        Ok(())
    }

    fn registered(&self, name: &str, path: &Path) -> Result<bool> {
        match self.registrations.borrow().get(name) {
            Some(expected) if expected != path => Err("registration conflict".into()),
            value => Ok(value.is_some()),
        }
    }

    fn register(&self, name: &str, path: &Path) -> Result<()> {
        if let Some(fragment) = &self.pending_fragment {
            assert!(!fragment.try_exists()?);
        }
        assert!(path.is_file());
        if self.interrupt.replace(false) {
            return Err("interrupted".into());
        }
        assert!(
            self.registrations
                .borrow_mut()
                .insert(name.into(), path.into())
                .is_none()
        );
        Ok(())
    }
}

#[test]
fn invalid_profile_names_never_start_installation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = dir.path();
    let settings = local.join(SETTINGS);
    fs::create_dir_all(settings.parent().unwrap())?;
    fs::write(&settings, PERSONAL)?;
    let windows = Fixture::default();
    for name in ["../bad", r"..\bad", r"C:\bad", "name:stream", "a/b", "a\0b"] {
        for check in [false, true] {
            let error = terminal(&windows, local, name, check, &pins()?).unwrap_err();
            assert!(error.to_string().contains("profile name"));
            assert!(!local.join(PROFILE).try_exists()?);
            assert!(!local.join(FONTS).try_exists()?);
            assert_eq!(fs::read_to_string(&settings)?, PERSONAL);
        }
    }
    assert_eq!(windows.downloads.get(), 0);
    assert!(windows.registrations.borrow().is_empty());
    Ok(())
}

#[test]
fn installed_fragment_is_published_after_registration_and_matches_profile() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = dir.path();
    let path = local.join(PROFILE);
    let windows = Fixture {
        pending_fragment: Some(path.clone()),
        ..Fixture::default()
    };
    let settings = local.join(SETTINGS);
    fs::create_dir_all(settings.parent().unwrap())?;
    fs::write(&settings, PERSONAL)?;
    assert!(windows.run(local, true).is_err());
    assert!(!path.try_exists()?);
    assert_eq!(fs::read_to_string(&settings)?, PERSONAL);
    windows.run(local, false)?;
    let text = fs::read_to_string(&path)?;
    for field in [
        r#""name": "my-terminal""#,
        r#""commandline": "pwsh.exe""#,
        r#""face": "OpenMono Nerd""#,
        r#""size": 16"#,
        r#""colorScheme": "Dotfiles GitHub Dark High Contrast""#,
        r##""background": "#000000""##,
    ] {
        assert!(text.contains(field), "Missing installed field: {field}");
    }
    assert_eq!(windows.registrations.borrow().len(), 4);
    assert_eq!(fs::read_to_string(settings)?, PERSONAL);
    Ok(())
}

#[test]
fn malformed_destinations_are_preserved_before_any_install() -> Result<()> {
    for path in [
        "Microsoft/Windows Terminal/Fragments",
        "Microsoft/Windows Terminal/Fragments/Dotfiles",
        PROFILE,
        FONTS,
        "Microsoft/Windows/Fonts/OpenMonoNerd-Regular.ttf",
    ] {
        let dir = tempfile::tempdir()?;
        let local = dir.path();
        let windows = Fixture::default();
        let settings = local.join(SETTINGS);
        fs::create_dir_all(settings.parent().unwrap())?;
        fs::write(&settings, PERSONAL)?;
        let obstacle = local.join(path);
        let marker = if path.ends_with(".json") || path.ends_with(".ttf") {
            obstacle.join("keep")
        } else {
            obstacle
        };
        fs::create_dir_all(marker.parent().unwrap())?;
        fs::write(&marker, "keep")?;
        for check in [false, true] {
            assert!(windows.run(local, check).is_err(), "Accepted {path}");
            assert_eq!(fs::read_to_string(&marker)?, "keep");
            assert_eq!(fs::read_to_string(&settings)?, PERSONAL);
            assert_eq!(windows.downloads.get(), 0);
            assert!(windows.registrations.borrow().is_empty());
        }
    }
    Ok(())
}

#[test]
fn linked_parent_cannot_redirect_fragment_or_font_install() -> Result<()> {
    for path in ["Microsoft/Windows Terminal/Fragments", FONTS] {
        let dir = tempfile::tempdir()?;
        let local = dir.path().join("local");
        let settings = local.join(SETTINGS);
        fs::create_dir_all(settings.parent().unwrap())?;
        fs::write(&settings, PERSONAL)?;
        let outside = dir.path().join("outside");
        fs::create_dir(&outside)?;
        let link = local.join(path);
        fs::create_dir_all(link.parent().unwrap())?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link)?;
        #[cfg(windows)]
        run(pwsh("New-Item -ItemType Junction -Path $env:LINK_PATH -Target $env:LINK_SOURCE -ErrorAction Stop | Out-Null")
            .env("LINK_PATH", &link).env("LINK_SOURCE", &outside))?;
        let windows = Fixture::default();
        for check in [false, true] {
            assert!(windows.run(&local, check).is_err(), "Followed {path}");
            assert_eq!(fs::read_dir(&outside)?.count(), 0);
            assert_eq!(fs::read_to_string(&settings)?, PERSONAL);
            assert_eq!(link.canonicalize()?, outside.canonicalize()?);
            assert_eq!(windows.downloads.get(), 0);
            assert!(windows.registrations.borrow().is_empty());
        }
    }
    Ok(())
}

impl Fixture {
    fn run(&self, local: &Path, check: bool) -> Result<()> {
        self.run_named(local, "my-terminal", check)
    }

    fn run_named(&self, local: &Path, name: &str, check: bool) -> Result<()> {
        let mut release = pins()?;
        release.sha256 = hex::encode(Sha256::digest(b"zip"));
        for (file, hash) in &mut release.files {
            *hash = hex::encode(Sha256::digest(file.as_bytes()));
        }
        terminal(self, local, name, check, &release)
    }
}

#[test]
fn existing_profile_with_partial_registrations_is_repaired_in_place() -> Result<()> {
    let root = tempfile::tempdir()?;
    let local = root.path();
    let windows = Fixture::default();
    let run = |check| windows.run_named(local, "test-terminal", check);
    run(false)?;
    let profile = local.join(PROFILE);
    // Existing installs compare the entire fragment, including whitespace and palette.
    assert_eq!(
        hex::encode(Sha256::digest(fs::read(&profile)?)),
        "8ce26df59d885f6ca0f79cce3524dae691558e30c2d0720a99726dd328fd4f55"
    );
    let mut files: Vec<_> = windows.registrations.borrow().values().cloned().collect();
    files.push(profile);
    for file in &files {
        fs::File::options()
            .write(true)
            .open(file)?
            .set_modified(std::time::UNIX_EPOCH)?;
    }
    let snapshot = || {
        files
            .iter()
            .map(|file| Ok((fs::read(file)?, fs::metadata(file)?.modified()?)))
            .collect::<io::Result<Vec<_>>>()
    };
    let original = snapshot()?;
    let complete = windows.registrations.borrow().clone();
    for style in ["Bold", "Italic"] {
        windows
            .registrations
            .borrow_mut()
            .remove(&format!("OpenMono Nerd {style} (TrueType)"))
            .unwrap();
    }
    let partial = windows.registrations.borrow().clone();
    assert_eq!(
        run(true).unwrap_err().to_string(),
        "Missing registration: OpenMono Nerd Bold (TrueType)"
    );
    assert_eq!(*windows.registrations.borrow(), partial);
    assert_eq!(snapshot()?, original);
    for check in [false, true, false, true] {
        run(check)?;
        assert_eq!(*windows.registrations.borrow(), complete);
        assert_eq!(snapshot()?, original);
    }
    assert_eq!(windows.downloads.get(), 1);
    Ok(())
}

impl scenario::Installer for Fixture {
    fn invoke(&self, local: &Path, check: bool) -> std::result::Result<(), String> {
        self.run(local, check).map_err(|e| e.to_string())
    }

    fn fonts(&self) -> scenario::Registry {
        self.registrations
            .borrow()
            .iter()
            .map(|(name, path)| {
                (
                    name.clone(),
                    serde_json::json!({"kind":"String","value":path}),
                )
            })
            .collect()
    }

    fn remove_regular(&self, expected: &Path) {
        let value = self
            .registrations
            .borrow_mut()
            .remove("OpenMono Nerd Regular (TrueType)")
            .unwrap();
        assert_eq!(value, expected);
    }
}

#[test]
fn terminal_ci_scenario_preserves_unrelated_state() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let windows = Fixture::default();
    windows
        .registrations
        .borrow_mut()
        .insert("Personal".into(), "other.ttf".into());
    scenario::verify(&windows, dir.path());
    Ok(())
}

#[test]
fn names_and_fragment_match_existing_profiles() -> Result<()> {
    for name in ["", "../bad", "-name", "a b", "a\n", "ü", &"x".repeat(65)] {
        assert!(fragment(name).is_err());
    }
    fragment(&"0".repeat(64))?;
    let text = fragment("my-terminal")?;
    assert!(text.ends_with('\n') && !text.contains('\r'));
    let json: serde_json::Value = serde_json::from_str(&text)?;
    assert_eq!(
        json["profiles"],
        serde_json::json!([{
            "name":"my-terminal","commandline":"pwsh.exe",
            "font":{"face":"OpenMono Nerd","size":16},
            "colorScheme":"Dotfiles GitHub Dark High Contrast"
        }])
    );
    assert_eq!(
        json["schemes"][0]["name"],
        json["profiles"][0]["colorScheme"]
    );
    assert_eq!(json["schemes"][0]["background"], "#000000");
    Ok(())
}

#[test]
fn repeat_apply_and_check_preserve_settings_and_reject_edits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = dir.path();
    let windows = Fixture::default();
    assert!(windows.run(local, true).is_err());
    assert_eq!(fs::read_dir(local)?.count(), 0);
    let settings = local.join(SETTINGS);
    fs::create_dir_all(settings.parent().unwrap())?;
    fs::write(&settings, PERSONAL)?;
    windows.run(local, false)?;
    let target = local.join(FRAGMENT);
    assert_eq!(fs::read_to_string(&target)?, fragment("my-terminal")?);
    assert_eq!(windows.registrations.borrow().len(), 4);
    assert_eq!(
        windows.registrations.borrow()["OpenMono Nerd Bold Italic (TrueType)"],
        local.join(FONTS).join("OpenMonoNerd-BoldItalic.ttf")
    );
    fs::remove_file(&target)?;
    assert!(windows.run(local, true).is_err());
    assert!(!target.exists());
    windows.run(local, false)?;
    assert_eq!(fs::read_to_string(&target)?, fragment("my-terminal")?);
    fs::File::options()
        .write(true)
        .open(&target)?
        .set_modified(std::time::UNIX_EPOCH)?;
    let before = fs::metadata(&target)?.modified()?;
    windows.run(local, false)?;
    assert_eq!(fs::metadata(&target)?.modified()?, before);
    assert_eq!(fs::read_to_string(&settings)?, PERSONAL);
    windows.run(local, true)?;
    assert_eq!(fs::metadata(&target)?.modified()?, before);
    fs::write(&target, "{}")?;
    fs::remove_file(local.join(FONTS).join("OpenMonoNerd-Regular.ttf"))?;
    for check in [true, false] {
        assert!(
            windows
                .run(local, check)
                .unwrap_err()
                .to_string()
                .contains("differs")
        );
        assert_eq!(fs::read_to_string(&target)?, "{}");
        assert_eq!(fs::read_to_string(&settings)?, PERSONAL);
    }
    assert_eq!(windows.downloads.get(), 1);
    assert_eq!(fs::read_to_string(target)?, "{}");
    assert_eq!(fs::read_to_string(settings)?, PERSONAL);
    Ok(())
}

#[test]
fn missing_fonts_and_registrations_are_repaired_but_drift_is_preserved() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let local = dir.path();
    let windows = Fixture::default();
    windows.run(local, false)?;
    let file = "OpenMonoNerd-Regular.ttf";
    let path = local.join(FONTS).join(file);
    let label = "OpenMono Nerd Regular (TrueType)";
    windows.registrations.borrow_mut().remove(label).unwrap();
    assert!(windows.run(local, true).is_err());
    assert!(!windows.registrations.borrow().contains_key(label));
    windows.run(local, false)?;
    assert_eq!(windows.downloads.get(), 1);
    fs::remove_file(&path)?;
    assert!(windows.run(local, true).is_err());
    assert!(!path.exists());
    windows.run(local, false)?;
    assert_eq!(
        *windows.extracted.borrow(),
        [format!("{}/{file}", pins()?.directory)]
    );
    windows.run(local, true)?;
    fs::write(&path, "personal")?;
    for check in [false, true] {
        assert!(
            windows
                .run(local, check)
                .unwrap_err()
                .to_string()
                .contains("SHA-256")
        );
    }
    assert_eq!(fs::read_to_string(&path)?, "personal");
    fs::write(&path, file)?;
    windows
        .registrations
        .borrow_mut()
        .insert(label.into(), "other.ttf".into());
    for check in [false, true] {
        assert_eq!(
            windows.run(local, check).unwrap_err().to_string(),
            "registration conflict"
        );
    }
    assert_eq!(
        windows.registrations.borrow()[label],
        Path::new("other.ttf")
    );
    assert_eq!(windows.downloads.get(), 2);
    Ok(())
}

#[test]
fn bad_download_or_last_font_publishes_nothing() -> Result<()> {
    for corrupt_archive in [true, false] {
        let dir = tempfile::tempdir()?;
        let windows = Fixture {
            corrupt_archive,
            corrupt_font: !corrupt_archive,
            ..Default::default()
        };
        assert!(
            windows
                .run(dir.path(), false)
                .unwrap_err()
                .to_string()
                .contains("SHA-256")
        );
        assert_eq!(windows.extracted.borrow().is_empty(), corrupt_archive);
        assert!(windows.registrations.borrow().is_empty());
        assert_eq!(fs::read_dir(dir.path().join(FONTS))?.count(), 0);
        assert!(!dir.path().join(FRAGMENT).exists());
    }
    Ok(())
}

#[test]
fn retry_after_registration_failure_reuses_verified_fonts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let windows = Fixture::default();
    windows.interrupt.set(true);
    assert!(windows.run(dir.path(), false).is_err());
    assert!(!dir.path().join(FRAGMENT).exists());
    windows.run(dir.path(), false)?;
    windows.run(dir.path(), true)?;
    assert_eq!(windows.downloads.get(), 1);
    Ok(())
}
