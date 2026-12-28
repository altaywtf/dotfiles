use super::*;

fn entries(dir: &Path) -> io::Result<Vec<fs::DirEntry>> {
    match fs::symlink_metadata(dir) {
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
