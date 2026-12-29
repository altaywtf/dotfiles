use super::*;
use std::io::Read;

fn pages(path: &Path) -> Option<(u64, u64, u64)> {
    let mut file = fs::File::open(path).ok()?;
    let mut header = [0u8; 100];
    file.read_exact(&mut header).ok()?;
    if &header[..16] != b"SQLite format 3\0" {
        return None;
    }
    let mut size = u16::from_be_bytes([header[16], header[17]]) as u64;
    if size == 1 {
        size = 65536;
    }
    if size < 512 || !size.is_power_of_two() {
        return None;
    }
    let number = |i: usize| u32::from_be_bytes(header[i..i + 4].try_into().unwrap()) as u64;
    let count = number(28);
    let free = number(36);
    let len = file.metadata().ok()?.len();
    if number(24) != number(92)
        || number(96) < 3_007_000
        || count == 0
        || free > count
        || !(count * size..=(count + 1) * size).contains(&len)
    {
        return None;
    }
    Some((size, count, free))
}

pub(super) fn logs(report: &mut Report<'_>, home: &Path, policy: &Settings) -> io::Result<()> {
    report.section("Codex log size")?;
    let threshold = |key: &str, default| {
        policy
            .get(key)
            .cloned()
            .or_else(|| variable(key))
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|n| *n <= 9_007_199_254_740_991)
            .unwrap_or(default)
    };
    let warn = threshold("CODEX_LOG_WARN_BYTES", 209_715_200);
    let fail = threshold("CODEX_LOG_FAIL_BYTES", 524_288_000);
    let reclaim = threshold("CODEX_LOG_RECLAIM_WARN_BYTES", 209_715_200);
    let floor = threshold("CODEX_LOG_RECLAIM_FLOOR_BYTES", 52_428_800);
    let percent = threshold("CODEX_LOG_FREELIST_WARN_RATIO", 50);
    for path in files::files(report, &home.join(".codex"), 0, false)? {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if !name.starts_with("logs")
            || !(name.ends_with(".sqlite") || name.ends_with(".sqlite-wal"))
        {
            continue;
        }
        let physical = path.metadata()?.len();
        let Some((size, count, free)) = pages(&path) else {
            report.finding(
                if physical >= fail {
                    Fail
                } else if physical >= warn {
                    Warn
                } else {
                    Pass
                },
                &format!("{name} physical size {physical} bytes; SQLite stats unavailable"),
            )?;
            continue;
        };
        let live = (count - free) * size;
        let ratio = free * 100 / count;
        let bytes = free * size;
        let detail =
            format!("{name} physical={physical} live={live} reclaimable={bytes} freelist={ratio}%");
        let high = bytes >= reclaim || (ratio >= percent && bytes >= floor);
        if live >= fail {
            report.finding(Fail, &detail)?;
            continue;
        }
        if live >= warn || !high {
            report.finding(if live >= warn { Warn } else { Pass }, &detail)?;
        }
        if high {
            report.finding(Warn, &format!("high reclaimable SQLite space: {detail}"))?;
        }
    }
    Ok(())
}

pub(super) fn private(report: &mut Report<'_>, home: &Path) -> io::Result<()> {
    report.section("Codex private state")?;
    let root = home.join(".codex");
    for dir in [
        "",
        "sessions",
        "archived_sessions",
        "shell_snapshots",
        "log",
        "app-server-control",
    ] {
        files::mode(report, &root.join(dir), Some(0o700), None, Fail)?;
    }
    for path in files::files(report, &root, 2, false)? {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if [".sqlite", ".sqlite3", ".db", ".log"]
            .iter()
            .any(|ext| name.ends_with(ext))
            || name.contains(".db-")
            || path
                .strip_prefix(&root)
                .is_ok_and(|p| p.parent().is_some_and(|d| d.iter().any(|s| s == "log")))
        {
            files::mode(report, &path, None, Some(Fail), Fail)?;
        }
    }
    report.section("Codex trust boundaries")?;
    let config = root.join("config.toml");
    files::mode(report, &config, Some(0o600), None, Fail)?;
    if !config.exists() {
        return report.finding(Warn, "missing Codex configuration");
    }
    let Ok(settings) = toml::from_str::<toml::Table>(&fs::read_to_string(config)?) else {
        return report.finding(Fail, "invalid Codex configuration");
    };
    let Some(projects) = settings
        .get("projects")
        .and_then(toml::Value::as_table)
        .filter(|p| !p.is_empty())
    else {
        return report.finding(Warn, "Codex has no trusted project entries");
    };
    let home = home.canonicalize()?;
    for project in projects.keys() {
        let path = Path::new(project);
        if !path.exists() {
            report.finding(Warn, "Codex trusts missing project path")?;
        }
        let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
        if path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
        {
            report.finding(Fail, "ambiguous Codex trust path")?;
        } else if path == home || path == home.join("projects") {
            report.finding(Warn, "Codex trusts broad home path")?;
        } else if path.starts_with(&home) {
            report.finding(Pass, "Codex trusted path stays under this user")?;
        } else if home.parent().is_some_and(|parent| path.starts_with(parent)) {
            report.finding(Fail, "Codex trusts another user's path")?;
        } else {
            report.finding(Warn, "Codex trusts path outside this home")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sqlite_header() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("logs.sqlite");
        for (size, free, valid) in [
            (4096u16, 1u32, true),
            (4096, 3, false),
            (256, 0, false),
            (768, 0, false),
            (1, 1, true),
        ] {
            let bytes = if size == 1 { 65536 } else { size as u64 };
            let mut data = vec![0; 2 * bytes as usize];
            data[..16].copy_from_slice(b"SQLite format 3\0");
            data[16..18].copy_from_slice(&size.to_be_bytes());
            for (index, value) in [(24, 7), (28, 2), (36, free), (92, 7), (96, 3_007_000)] {
                data[index..index + 4].copy_from_slice(&value.to_be_bytes());
            }
            fs::write(&file, &data).unwrap();
            assert_eq!(pages(&file), valid.then_some((bytes, 2, free as u64)));
            data[92] = 1;
            fs::write(&file, &data).unwrap();
            assert_eq!(pages(&file), None);
        }
    }
}
