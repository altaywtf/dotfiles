use super::*;
use std::cell::{Cell, RefCell};

#[derive(Default)]
struct Fixture {
    registrations: RefCell<BTreeMap<String, PathBuf>>,
    downloads: Cell<usize>,
    extracted: RefCell<Vec<String>>,
    corrupt_archive: bool,
    corrupt_font: bool,
    interrupt: Cell<bool>,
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

impl Fixture {
    fn run(&self, local: &Path, check: bool) -> Result<()> {
        let mut release = pins()?;
        release.sha256 = hex::encode(Sha256::digest(b"zip"));
        for (file, hash) in &mut release.files {
            *hash = hex::encode(Sha256::digest(file.as_bytes()));
        }
        terminal(self, local, "my-terminal", check, &release)
    }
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
    let settings = local.join("Microsoft/Windows Terminal/settings.json");
    fs::create_dir_all(settings.parent().unwrap())?;
    fs::write(&settings, "// personal")?;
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
    }
    assert_eq!(windows.downloads.get(), 1);
    assert_eq!(fs::read_to_string(target)?, "{}");
    assert_eq!(fs::read_to_string(settings)?, "// personal");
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
