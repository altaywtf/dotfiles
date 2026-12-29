use super::*;

fn entries(dir: &Path) -> io::Result<Vec<fs::DirEntry>> {
    match fs::metadata(dir) {
        Ok(m) if m.is_dir() => fs::read_dir(dir)?.collect(),
        Ok(_) => Ok(Vec::new()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn discover(dir: &Path, worktrees: bool, depth: u8, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in entries(dir)? {
        if !entry.file_type()?.is_dir() || entry.file_name().as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let path = entry.path();
        match fs::symlink_metadata(path.join(".git")) {
            Ok(m) if m.is_dir() || worktrees && m.is_file() => paths.push(path.clone()),
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => (),
        }
        if depth > 1 {
            discover(&path, worktrees, depth - 1, paths)?;
        }
    }
    Ok(())
}

pub(super) fn trust(
    home: &Path,
    root: &Path,
    existing: &Map<String, Value>,
    edits: &mut Vec<Value>,
) -> io::Result<()> {
    for (base, worktrees) in [
        (home.join("projects"), false),
        (home.join(".worktrees"), true),
        (root.join("worktrees"), true),
    ] {
        let key = |path: &str| {
            let relative = Path::new(path).strip_prefix(&base).ok()?;
            let valid = (1..=2).contains(&relative.components().count())
                && relative
                    .components()
                    .all(|p| matches!(p, Component::Normal(_)));
            (valid && !path.contains(['"', '\\']) && !path.chars().any(char::is_control))
                .then(|| format!("projects.\"{path}\""))
        };
        let mut paths = Vec::new();
        discover(&base, worktrees, 2, &mut paths)?;
        paths.sort();
        for path in paths {
            if let Some(path) = path.to_str()
                && !existing.contains_key(path)
                && let Some(prefix) = key(path)
            {
                edits.push(edit(
                    &format!("{prefix}.trust_level"),
                    json!("trusted"),
                    "upsert",
                ));
            }
        }
        for path in existing.keys() {
            if let Some(prefix) = key(path)
                && !Path::new(path).try_exists()?
            {
                edits.push(edit(&prefix, Value::Null, "replace"));
            }
        }
    }
    Ok(())
}

pub(super) fn restrict(path: &Path, dir: bool, mode: u32, report: &mut String) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.uid() != rustix::process::getuid().as_raw()
        || !(if dir {
            meta.is_dir()
        } else {
            meta.is_file() && meta.nlink() == 1
        })
    {
        return Err(Error::other("Unexpected Codex state path"));
    }
    if meta.mode() & 0o777 != mode {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
        report.push_str(&format!("\nrestricted Codex state: {}", path.display()));
    }
    Ok(())
}

fn protect_files(dir: &Path, depth: u8, report: &mut String) -> io::Result<()> {
    for entry in entries(dir)? {
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() && depth > 0 {
            protect_files(&path, depth - 1, report)?;
        }
        if kind.is_file() {
            let name = path.to_string_lossy();
            if [".sqlite", ".sqlite3", ".db", ".log"]
                .iter()
                .any(|ext| name.ends_with(ext))
                || name.contains("/log/")
                || entry.file_name().to_string_lossy().contains(".db-")
            {
                let mode = entry.metadata()?.mode();
                if mode & 0o077 != 0 {
                    restrict(&path, false, mode & 0o700, report)?;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn protect(root: &Path, report: &mut String) -> io::Result<()> {
    for dir in [
        "",
        "sessions",
        "archived_sessions",
        "shell_snapshots",
        "log",
        "app-server-control",
    ] {
        let path = root.join(dir);
        if !path.is_symlink() && path.try_exists()? && path.is_dir() {
            restrict(&path, true, 0o700, report)?;
        }
    }
    protect_files(root, 2, report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn discover_only_visible_checkouts_and_opt_in_worktrees() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("projects");
        let mut paths = Vec::new();
        discover(&root, false, 2, &mut paths)?;
        assert!(paths.is_empty());
        for name in [
            "solo/.git",
            "owner/repo/.git",
            "owner/repo/nested/.git",
            ".hidden/.git",
            "owner/plain",
            "owner/worktree",
        ] {
            fs::create_dir_all(root.join(name))?;
        }
        fs::write(root.join("owner/worktree/.git"), "gitdir: elsewhere\n")?;
        symlink(root.join("owner/repo"), root.join("owner/alias"))?;
        for worktrees in [false, true] {
            paths.clear();
            discover(&root, worktrees, 2, &mut paths)?;
            paths.sort();
            let mut wanted = vec![root.join("owner/repo"), root.join("solo")];
            if worktrees {
                wanted.insert(1, root.join("owner/worktree"));
            }
            assert_eq!(paths, wanted);
        }
        Ok(())
    }

    #[test]
    fn trust_keeps_existing_choices_and_prunes_only_missing_checkout_paths() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let root = home.join("custom-codex");
        let projects = home.join("projects");
        symlink(home.join("sources"), &projects)?;
        for name in ["kept", "empty", "new", r#""quoted""#] {
            fs::create_dir_all(home.join("sources/owner").join(name).join(".git"))?;
        }
        symlink(projects.join("owner/new"), projects.join("alias"))?;
        for tree in [
            home.join(".worktrees/lane"),
            root.join("worktrees/lane"),
            projects.join("worktree"),
        ] {
            fs::create_dir_all(&tree)?;
            fs::write(tree.join(".git"), "gitdir: elsewhere\n")?;
        }
        let mut existing = Map::new();
        for name in [
            "",
            "projects",
            "projects/owner/gone",
            "projects/owner/gone/deeper/still",
            "elsewhere",
            "other/projects/repo",
        ] {
            existing.insert(
                home.join(name).display().to_string(),
                json!({"trust_level":"trusted"}),
            );
        }
        existing.insert(
            projects.join("owner/kept").display().to_string(),
            json!({"trust_level":"untrusted"}),
        );
        existing.insert(
            projects.join("owner/empty").display().to_string(),
            json!({}),
        );
        let mut edits = Vec::new();
        trust(home, &root, &existing, &mut edits)?;
        let add = |path: PathBuf| json!({"keyPath":format!("projects.\"{}\".trust_level",path.display()),"value":"trusted","mergeStrategy":"upsert"});
        assert_eq!(
            edits,
            [
                add(projects.join("owner/new")),
                json!({"keyPath":format!("projects.\"{}/owner/gone\"",projects.display()),"value":null,"mergeStrategy":"replace"}),
                add(home.join(".worktrees/lane")),
                add(root.join("worktrees/lane"))
            ]
        );
        Ok(())
    }

    #[test]
    fn protect_repairs_loose_state_once_and_leaves_skills_and_links_alone() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join(".codex");
        let mut report = String::new();
        protect(&root, &mut report)?;
        assert!(report.is_empty());
        for dir in [
            "",
            "sessions",
            "sessions/2026",
            "shell_snapshots",
            "log",
            "skills",
        ] {
            fs::create_dir_all(root.join(dir))?;
            fs::set_permissions(root.join(dir), fs::Permissions::from_mode(0o755))?;
        }
        let private = [
            "state_5.sqlite",
            "log/codex-tui.log",
            "sessions/2026/deep.sqlite",
            "state.db-wal",
        ];
        for name in private.into_iter().chain(["skills/SKILL.md"]) {
            fs::write(root.join(name), "")?;
            fs::set_permissions(root.join(name), fs::Permissions::from_mode(0o644))?;
        }
        symlink(root.join("skills/SKILL.md"), root.join("link.db"))?;
        protect(&root, &mut report)?;
        let mode = |name: &str| fs::metadata(root.join(name)).unwrap().mode() & 0o777;
        for name in ["", "sessions", "shell_snapshots", "log"] {
            assert_eq!(mode(name), 0o700, "{name}");
        }
        for name in private {
            assert_eq!(mode(name), 0o600, "{name}");
            assert!(report.contains(name));
        }
        assert_eq!(mode("skills"), 0o755);
        assert_eq!(mode("skills/SKILL.md"), 0o644);
        report.clear();
        protect(&root, &mut report)?;
        assert!(report.is_empty());
        Ok(())
    }
}
