use crate::Result;
use rusqlite::{Connection, MAIN_DB, OpenFlags, backup::NO_PROGRESS};
use serde::Serialize;
use std::{
    env, fs,
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

#[derive(Default, Serialize)]
struct Report {
    messages: i64,
    claude: usize,
    codex: usize,
    histories: usize,
    unavailable: usize,
    unmapped: i64,
}

// Junctions and other Windows reparse points can lead outside the source tree.
fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("Linked transcript source".into());
        }
    }
    if meta.is_symlink() {
        return Err("Linked transcript source".into());
    }
    Ok(Some(meta))
}

fn directory(path: &Path) -> Result<bool> {
    match metadata(path)? {
        Some(meta) if !meta.is_dir() => Err("Expected a real source directory".into()),
        meta => Ok(meta.is_some()),
    }
}

fn transcripts(source: &Path, target: &Path) -> Result<usize> {
    if !directory(source)? {
        return Ok(0);
    }
    let mut count = 0;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        let dest = target.join(entry.file_name());
        let meta = metadata(&path)?.ok_or("Transcript disappeared")?;
        if meta.is_dir() {
            count += transcripts(&path, &dest)?;
        } else if meta.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
            let file = fs::File::open(path)?;
            let size = file.metadata()?.len();
            if size == 0 {
                continue;
            }
            fs::create_dir_all(target)?;
            let mut options = fs::File::options();
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut output = BufWriter::new(options.create_new(true).write(true).open(dest)?);
            // Ignore concurrent appends. A short read or partial final record fails the run.
            let mut input = BufReader::new(file.take(size));
            let mut line = Vec::new();
            while input.read_until(b'\n', &mut line)? != 0 {
                if line != b"\n" {
                    serde_json::from_slice::<serde::de::IgnoredAny>(&line).map_err(
                        |_| "Incomplete transcript record; retry after the writer finishes",
                    )?;
                }
                output.write_all(&line)?;
                line.clear();
            }
            if input.get_ref().limit() != 0 {
                return Err("Transcript truncated during snapshot".into());
            }
            output.flush()?;
            count += 1;
        }
    }
    Ok(count)
}

fn check_database(path: &Path) -> Result<()> {
    if !metadata(path)?.is_some_and(|m| m.is_file()) {
        return Err("Expected a regular transcript database".into());
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        if metadata(Path::new(&sidecar))?.is_some_and(|m| !m.is_file()) {
            return Err("Invalid database sidecar".into());
        }
    }
    Ok(())
}

fn output(path: &Path) -> Result<Connection> {
    fs::create_dir_all(path.parent().unwrap())?;
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;")?;
    Ok(db)
}

fn attach(db: &Connection, path: &Path, standalone: bool) -> Result<()> {
    let mut uri = Url::from_file_path(path).map_err(|_| "Invalid transcript database path")?;
    uri.set_query(Some(if standalone {
        "mode=ro&immutable=1"
    } else {
        "mode=ro"
    }));
    db.execute("ATTACH ? AS input", [uri.as_str()])?;
    Ok(())
}

fn opencode(home: &Path, target: &Path) -> Result<i64> {
    let file = ".local/share/opencode/opencode.db";
    let source = home.join(file);
    check_database(&source)?;
    let db = output(&target.join(file))?;
    attach(&db, &source, false)?;
    // Project directly into a fresh database so excluded data never reaches its free pages.
    db.execute_batch(
        "BEGIN;
         CREATE TABLE main.session_v2 AS SELECT id,directory,parent_id FROM input.session_v2;
         CREATE TABLE main.session_message AS SELECT id,session_id,seq,type,time_created,time_updated,
           json_remove(data,'$.native','$.credentialID') AS data FROM input.session_message;
         CREATE TABLE main.session_part AS SELECT session_id,message_id,ordinal,time_updated,
           json_remove(data,'$.native','$.credentialID') AS data FROM input.session_part;
         CREATE INDEX main.parts ON session_part(message_id,ordinal);
         COMMIT;",
    )?;
    if db.query_row("PRAGMA main.integrity_check", [], |r| r.get::<_, String>(0))? != "ok" {
        return Err("Invalid OpenCode snapshot".into());
    }
    let n = db.query_row("SELECT count(*) FROM main.session_message", [], |r| {
        r.get(0)
    })?;
    if n == 0 {
        return Err("Empty OpenCode snapshot".into());
    }
    Ok(n)
}

fn projects(
    root: &Path,
    histories: &[PathBuf],
    states: &[PathBuf],
    report: &mut Report,
) -> Result<()> {
    let db = output(&root.join("thread_projects.sqlite"))?;
    db.execute_batch(
        "CREATE TABLE threads(id TEXT PRIMARY KEY NOT NULL, cwd TEXT, source TEXT) STRICT;
         CREATE TEMP TABLE candidates(id TEXT, cwd TEXT, source TEXT, UNIQUE(id,cwd,source));",
    )?;
    for file in histories {
        attach(&db, file, true)?;
        if db.query_row("PRAGMA input.quick_check", [], |r| r.get::<_, String>(0))? != "ok"
            || !db.query_row(
                "SELECT EXISTS(SELECT thread_id FROM input.thread_items)",
                [],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err("Invalid or empty Codex history snapshot".into());
        }
        db.execute_batch(
            "INSERT OR IGNORE INTO main.threads(id) SELECT DISTINCT thread_id FROM input.thread_items;
             DETACH input;",
        )?;
    }
    for file in states {
        if attach(&db, file, false).is_err() {
            report.unavailable += 1;
            continue;
        }
        let result = db.execute(
            "INSERT OR IGNORE INTO candidates
             SELECT h.id, t.cwd, CASE
               WHEN json_valid(t.source) AND json_type(t.source,'$.subagent') IS NOT NULL THEN 'subagent'
               WHEN t.source IN ('cli','vscode','exec','mcp','appServer') THEN t.source
               ELSE 'unknown' END
             FROM input.threads t JOIN main.threads h ON h.id=t.id
             WHERE typeof(t.cwd)='text' AND length(t.cwd)>0;",
            [],
        );
        db.execute_batch("DETACH input;")?;
        if result.is_err() {
            report.unavailable += 1;
        }
    }
    db.execute_batch(
        "UPDATE threads SET (cwd,source) =
           (SELECT cwd,source FROM candidates WHERE candidates.id=threads.id
            GROUP BY id HAVING count(*)=1);",
    )?;
    if db.query_row("PRAGMA main.quick_check", [], |r| r.get::<_, String>(0))? != "ok" {
        return Err("Invalid Codex project snapshot".into());
    }
    report.unmapped = db.query_row("SELECT count(*) FROM threads WHERE cwd IS NULL", [], |r| {
        r.get(0)
    })?;
    Ok(())
}

fn numbered(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|s| s.strip_suffix(".sqlite"))
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

fn codex(home: &Path, target: &Path, report: &mut Report) -> Result<()> {
    let mut histories = Vec::new();
    let mut states = Vec::new();
    for entry in fs::read_dir(home.join(".codex"))? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let source = entry.path();
        if numbered(&name, "state_") {
            check_database(&source)?;
            states.push(source);
        } else if numbered(&name, "thread_history_") {
            check_database(&source)?;
            fs::create_dir_all(target)?;
            let dest = target.join(entry.file_name());
            let input = Connection::open_with_flags(
                source,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )?;
            input.busy_timeout(Duration::from_secs(5))?;
            input.execute_batch("PRAGMA trusted_schema=OFF; BEGIN;")?;
            // BEGIN defers the read. Pin the snapshot before writes can restart each backup step.
            input.query_row("SELECT 1 FROM sqlite_schema LIMIT 1", [], |_| Ok(()))?;
            input.backup(MAIN_DB, &dest, NO_PROGRESS)?;
            histories.push(dest);
        }
    }
    report.histories = histories.len();
    if !histories.is_empty() {
        projects(target, &histories, &states, report)?;
    }
    Ok(())
}

pub(super) fn stage(target: &Path) -> Result<()> {
    let home = PathBuf::from(
        env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).ok_or("Missing home")?,
    );
    if !home.is_absolute() {
        return Err("Expected an absolute home directory".into());
    }
    for (key, default) in [
        ("CODEX_HOME", ".codex"),
        ("CLAUDE_CONFIG_DIR", ".claude"),
        ("XDG_DATA_HOME", ".local/share"),
    ] {
        if let Some(value) = env::var_os(key).filter(|v| !v.is_empty())
            && Path::new(&value) != home.join(default)
        {
            return Err(format!("Portable sources require the default {key} location").into());
        }
    }
    let target = std::path::absolute(target)?;
    let dir = &mut fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(dir, 0o700);
    if let Err(error) = dir.create(&target) {
        if error.kind() == io::ErrorKind::AlreadyExists {
            return Err("Staging directory already exists".into());
        }
        return Err(error.into());
    }
    let destination = target.canonicalize()?;
    for path in [
        ".local",
        ".local/share",
        ".local/share/opencode",
        ".claude",
        ".codex",
    ] {
        let source = home.join(path);
        if directory(&source)? && destination.starts_with(source.canonicalize()?) {
            return Err("Stage outside the source directories".into());
        }
    }
    let copy = |path: &str| transcripts(&home.join(path), &target.join(path));
    let mut report = Report {
        messages: opencode(&home, &target)?,
        claude: copy(".claude/projects")?,
        codex: copy(".codex/sessions")? + copy(".codex/archived_sessions")?,
        ..Report::default()
    };
    codex(&home, &target.join(".codex"), &mut report)?;
    if report.claude == 0 || (report.codex == 0 && report.histories == 0) {
        return Err("Missing transcript sources".into());
    }
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
