use super::*;
use std::os::unix::fs::MetadataExt;
fn sync(home: &Path, roots: &BTreeMap<String, PathBuf>, check: bool) -> io::Result<()> {
    super::sync(home, roots, &BTreeSet::new(), check, Destination::Editor)
}
use std::os::unix::fs::symlink;

fn plugin(root: &Path) -> io::Result<()> {
    fs::create_dir_all(root.join("skills/demo"))?;
    fs::create_dir_all(root.join("rules"))?;
    fs::write(root.join("plugin.json"), r#"{"name":"demo"}"#)?;
    fs::write(root.join("skills/demo/SKILL.md"), "# Skill\n")?;
    fs::write(root.join("rules/style.md"), "Use tabs.\n")
}

fn map(items: &[(&str, &Path)]) -> BTreeMap<String, PathBuf> {
    items
        .iter()
        .map(|(name, path)| ((*name).to_owned(), path.to_path_buf()))
        .collect()
}

#[test]
fn materializes_only_plugin_content_and_converts_rules() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().join("home");
    fs::create_dir(&home)?;
    let src = tmp.path().join("src");
    plugin(&src)?;
    fs::write(src.join("mcp.json"), r#"{"mcpServers":{}}"#)?;
    fs::write(src.join("hooks.json"), "{}")?;
    fs::write(src.join("rules/notes.txt"), "ignore")?;
    let roots = map(&[("demo", &src)]);
    sync(&home, &roots, false)?;
    let target = home.join(".cursor/plugins/local/demo");
    assert!(target.is_dir() && !target.is_symlink());
    assert_eq!(
        fs::read_to_string(target.join("plugin.json"))?,
        r#"{"name":"demo"}"#
    );
    assert_eq!(
        fs::read_to_string(target.join("mcp.json"))?,
        r#"{"mcpServers":{}}"#
    );
    assert_eq!(
        fs::read_to_string(target.join("skills/demo/SKILL.md"))?,
        "# Skill\n"
    );
    assert_eq!(
        fs::read_to_string(target.join("rules/style.mdc"))?,
        "---\nalwaysApply: true\n---\n\nUse tabs.\n"
    );
    assert!(!target.join("rules/style.md").exists());
    assert!(!target.join("rules/notes.txt").exists());
    assert!(!target.join("hooks.json").exists());
    assert_eq!(fs::read_dir(&target)?.count(), 4);
    sync(&home, &roots, true)?;
    sync(&home, &BTreeMap::new(), false)?;
    assert!(!target.exists());
    sync(&home, &BTreeMap::new(), false)?;
    Ok(())
}

#[test]
fn check_mode_detects_drift_without_writing() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().join("home");
    fs::create_dir(&home)?;
    let src = tmp.path().join("src");
    plugin(&src)?;
    let roots = map(&[("demo", &src)]);
    let error = sync(&home, &roots, true).unwrap_err();
    assert!(error.to_string().contains("drift"));
    assert!(!home.join(".cursor").exists());
    assert!(!home.join(".local").exists());
    sync(&home, &roots, false)?;
    let target = home.join(".cursor/plugins/local/demo");
    fs::write(target.join("rules/style.mdc"), "edited\n")?;
    let error = sync(&home, &roots, true).unwrap_err();
    assert!(error.to_string().contains("modified"));
    assert_eq!(
        fs::read_to_string(target.join("rules/style.mdc"))?,
        "edited\n"
    );
    assert!(sync(&home, &roots, false).is_err());
    assert_eq!(
        fs::read_to_string(target.join("rules/style.mdc"))?,
        "edited\n"
    );
    Ok(())
}

#[test]
fn source_changes_update_or_drift() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().join("home");
    fs::create_dir(&home)?;
    let src = tmp.path().join("src");
    plugin(&src)?;
    let roots = map(&[("demo", &src)]);
    sync(&home, &roots, false)?;
    fs::write(src.join("rules/style.md"), "New rule.\n")?;
    let error = sync(&home, &roots, true).unwrap_err();
    assert!(error.to_string().contains("drift"));
    sync(&home, &roots, false)?;
    let target = home.join(".cursor/plugins/local/demo");
    assert!(fs::read_to_string(target.join("rules/style.mdc"))?.contains("New rule."));
    Ok(())
}

#[test]
fn removes_only_unmodified_owned_plugins() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().join("home");
    fs::create_dir(&home)?;
    let a = tmp.path().join("a");
    plugin(&a)?;
    let b = tmp.path().join("b");
    plugin(&b)?;
    let roots = map(&[("a", &a), ("b", &b)]);
    sync(&home, &roots, false)?;
    let local = home.join(".cursor/plugins/local/local-only");
    fs::create_dir(&local)?;
    fs::write(local.join("mine"), "local")?;
    sync(&home, &map(&[("a", &a)]), false)?;
    assert!(!home.join(".cursor/plugins/local/b").exists());
    assert!(home.join(".cursor/plugins/local/a").exists());
    assert_eq!(fs::read_to_string(local.join("mine"))?, "local");
    sync(&home, &BTreeMap::new(), false)?;
    assert!(!home.join(".cursor/plugins/local/a").exists());
    assert!(local.exists());
    Ok(())
}

#[test]
fn preserves_modified_plugin_on_deselection() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().join("home");
    fs::create_dir(&home)?;
    let src = tmp.path().join("src");
    plugin(&src)?;
    sync(&home, &map(&[("demo", &src)]), false)?;
    let target = home.join(".cursor/plugins/local/demo");
    fs::write(target.join("extra"), "mine")?;
    let error = sync(&home, &BTreeMap::new(), false).unwrap_err();
    assert!(error.to_string().contains("modified"));
    assert_eq!(fs::read_to_string(target.join("extra"))?, "mine");
    assert!(sync(&home, &BTreeMap::new(), true).is_err());
    Ok(())
}

#[test]
fn refuses_unmanaged_collisions_and_symlinks() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().join("home");
    fs::create_dir(&home)?;
    let src = tmp.path().join("src");
    plugin(&src)?;
    let parent = home.join(".cursor/plugins/local");
    fs::create_dir_all(&parent)?;
    let unmanaged = parent.join("demo");
    fs::create_dir(&unmanaged)?;
    fs::write(unmanaged.join("local"), "keep")?;
    let roots = map(&[("demo", &src)]);
    let error = sync(&home, &roots, false).unwrap_err();
    assert!(error.to_string().contains("unmanaged"));
    assert_eq!(fs::read_to_string(unmanaged.join("local"))?, "keep");
    fs::remove_dir_all(&unmanaged)?;
    symlink(tmp.path().join("outside"), &unmanaged)?;
    assert!(sync(&home, &roots, false).is_err());
    assert!(unmanaged.is_symlink());
    let other = tmp.path().join("other");
    plugin(&other)?;
    symlink(tmp.path().join("outside"), other.join("skills/link"))?;
    assert!(sync(&home, &map(&[("other", &other)]), false).is_err());
    assert!(!parent.join("other").exists());
    Ok(())
}

#[test]
fn recovers_when_interrupted_before_the_receipt() -> io::Result<()> {
    for update in [false, true] {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().join("home");
        fs::create_dir(&home)?;
        let src = tmp.path().join("src");
        plugin(&src)?;
        let roots = map(&[("demo", &src)]);
        let receipt = home.join(".local/state/dotfiles/agents/grok-editor.json");
        let mut previous = None;
        if update {
            sync(&home, &roots, false)?;
            previous = Some(fs::read(&receipt)?);
            fs::write(src.join("rules/style.md"), "New rule.\n")?;
        }
        sync(&home, &roots, false)?;
        let recorded = fs::read(&receipt)?;
        // A kill after the rename leaves the new copy beside the old receipt.
        let restore = || match &previous {
            Some(bytes) => fs::write(&receipt, bytes),
            None => fs::remove_file(&receipt),
        };
        restore()?;
        let target = home.join(".cursor/plugins/local/demo");
        let installed = current(&target)?;
        let inode = fs::metadata(&target)?.ino();

        let error = sync(&home, &roots, true).unwrap_err().to_string();
        assert!(error.contains("drift"), "{error}");
        assert_eq!(fs::read(&receipt).ok(), previous);
        assert_eq!(current(&target)?, installed);

        sync(&home, &roots, false)?;
        assert_eq!(fs::read(&receipt)?, recorded);
        assert_eq!(current(&target)?, installed);
        // Recovery must not move a working plugin out of place.
        assert_eq!(fs::metadata(&target)?.ino(), inode);
        sync(&home, &roots, true)?;

        restore()?;
        fs::write(target.join("rules/style.mdc"), "edited\n")?;
        let error = sync(&home, &roots, false).unwrap_err().to_string();
        assert!(error.contains("Kept"), "{error}");
        assert_eq!(fs::read(&receipt).ok(), previous);
        assert_eq!(
            fs::read_to_string(target.join("rules/style.mdc"))?,
            "edited\n"
        );
    }
    Ok(())
}
