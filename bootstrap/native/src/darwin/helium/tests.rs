use super::*;
use std::os::unix::fs::{MetadataExt, symlink};

fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
fn mode(path: &Path) -> u32 {
    path.metadata().unwrap().mode() & 0o777
}
fn extensions(root: &Path) {
    let dir = root.join("External Extensions");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    for id in [
        "aeblfdkhhhdcdjpifhhbdiojplfjncoa",
        "mfnicocicmmlkpjnaffgihfjhdgjkdjg",
    ] {
        let file = dir.join(format!("{id}.json"));
        assert_eq!(
            read(&file),
            json!({"external_update_url":"https://services.helium.imput.net/ext"})
        );
        assert_eq!(mode(&file), 0o600);
    }
}

#[test]
fn fresh_private_profile() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("Helium");
    preferences(&root, Some(1), false)?;
    let first = root.join("Default/Preferences");
    assert_eq!(read(&first), json!({"helium":{"browser":{"layout":2}}}));
    assert_eq!(mode(&first), 0o600);
    assert_eq!(
        read(&root.join("Local State")),
        json!({"browser":{"enabled_labs_experiments":["helium-noise-canvas@2","helium-noise-audio@2"]}})
    );
    extensions(&root);
    Ok(())
}

#[test]
fn preserves_profile_data_modes_and_inodes_on_repeat() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::write(root.join("BrowserMetrics-spare.pma"), "metrics")?;
    for name in ["Default", "Profile 2", "System Profile", "Guest Profile"] {
        fs::create_dir(root.join(name))?;
        fs::write(root.join(name).join("Preferences"), "{}")?;
    }
    let first = root.join("Default/Preferences");
    let state = root.join("Local State");
    fs::write(
        &first,
        r#"{"helium":{"browser":{"layout":0,"vertical_right_aligned":true},"other":1},"keep":"dünya"}"#,
    )?;
    fs::write(
        &state,
        r#"{"browser":{"enabled_labs_experiments":["helium-noise-canvas@1","other-flag@1",3],"last":"x"},"keep":1}"#,
    )?;
    for file in [&first, &state] {
        fs::set_permissions(file, fs::Permissions::from_mode(0o640))?;
    }
    preferences(root, Some(1), false)?;
    assert_eq!(
        read(&first),
        json!({"helium":{"browser":{"layout":2,"vertical_right_aligned":true},"other":1},"keep":"dünya"})
    );
    assert_eq!(
        read(&root.join("Profile 2/Preferences"))["helium"]["browser"]["layout"],
        2
    );
    for name in ["System Profile", "Guest Profile"] {
        assert_eq!(
            fs::read_to_string(root.join(name).join("Preferences"))?,
            "{}"
        );
    }
    assert_eq!(
        read(&state),
        json!({"browser":{"enabled_labs_experiments":["other-flag@1",3,"helium-noise-canvas@2","helium-noise-audio@2"],"last":"x"},"keep":1})
    );
    assert_eq!((mode(&first), mode(&state)), (0o640, 0o640));
    extensions(root);
    let paths = [
        first,
        state,
        root.join("External Extensions/aeblfdkhhhdcdjpifhhbdiojplfjncoa.json"),
    ];
    let stamp = || {
        paths.each_ref().map(|p| {
            let info = p.metadata().unwrap();
            (info.ino(), info.modified().unwrap())
        })
    };
    let before = stamp();
    preferences(root, Some(1), false)?;
    assert_eq!(stamp(), before);
    Ok(())
}

#[test]
fn refuses_running_unknown_and_malformed_without_partial_writes() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::create_dir(root.join("Default"))?;
    let first = root.join("Default/Preferences");
    fs::write(&first, "{}")?;
    assert!(
        preferences(root, Some(0), false)
            .unwrap_err()
            .to_string()
            .contains("Quit Helium")
    );
    preferences(root, Some(0), true)?;
    for status in [Some(2), None] {
        assert!(
            preferences(root, status, true)
                .unwrap_err()
                .to_string()
                .contains("Could not check")
        );
    }
    assert_eq!(fs::read_dir(root)?.count(), 1);
    fs::create_dir(root.join("Profile 2"))?;
    for (file, bad) in [
        (
            "Profile 2/Preferences",
            vec![
                "not json",
                r#"{"helium":[]}"#,
                r#"{"helium":{"browser":42}}"#,
            ],
        ),
        (
            "Local State",
            vec![
                "not json",
                r#"{"browser":{"enabled_labs_experiments":"x"}}"#,
            ],
        ),
    ] {
        let path = root.join(file);
        for data in bad {
            fs::write(&path, data)?;
            assert!(preferences(root, Some(1), false).is_err());
            assert_eq!(fs::read_to_string(&path)?, data);
            assert_eq!(fs::read_to_string(&first)?, "{}");
        }
        fs::remove_file(path)?;
    }
    symlink(&first, root.join("Local State"))?;
    assert!(preferences(root, Some(1), false).is_err());
    assert_eq!(fs::read_to_string(first)?, "{}");
    Ok(())
}

#[test]
fn asks_once_for_linked_schemes() -> io::Result<()> {
    for (linked, mut current, expected) in [
        (true, false, "-d http|-s net.imput.helium http|-d https"),
        (
            false,
            false,
            "-d http|-s net.imput.helium http|-d https|-s net.imput.helium https",
        ),
        (false, true, "-d http|-d https"),
    ] {
        let mut calls = vec![];
        set_schemes(|args| {
            calls.push(args.join(" "));
            if args[0] == "-s" && linked {
                current = true;
            }
            Ok(Reply {
                code: Some(0),
                stdout: if current {
                    "net.imput.helium\n"
                } else {
                    "com.google.Chrome\n"
                }
                .into(),
                stderr: String::new(),
            })
        })?;
        assert_eq!(calls.join("|"), expected);
    }
    Ok(())
}

#[test]
fn validates_extensions_before_writes_and_keeps_unrelated_settings() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("External Extensions");
    fs::create_dir(&dir)?;
    let extension = dir.join(format!("{}.json", EXTENSIONS[1]));
    fs::write(&extension, "[]")?;
    assert!(preferences(root.path(), Some(1), false).is_err());
    assert!(!root.path().join("Default").exists());
    assert!(!root.path().join("Local State").exists());
    assert_eq!(fs::read_dir(&dir)?.count(), 1);
    fs::write(&extension, r#"{"keep":true,"external_update_url":"old"}"#)?;
    fs::set_permissions(&extension, fs::Permissions::from_mode(0o640))?;
    preferences(root.path(), Some(1), false)?;
    assert_eq!(
        read(&extension),
        json!({"keep":true,"external_update_url":"https://services.helium.imput.net/ext"})
    );
    assert_eq!(mode(&extension), 0o640);
    Ok(())
}
