use super::*;
use rusqlite::{Connection, MAIN_DB, OpenFlags, backup::NO_PROGRESS};
use std::env;
use std::os::unix::fs::PermissionsExt;
use tempfile::TempPath;
use url::Url;

fn database_error(error: rusqlite::Error) -> Error {
    let code = error
        .sqlite_error_code()
        .map_or_else(|| "invalid result".into(), |code| format!("{code:?}"));
    Error::other(format!("Codex snapshot database error: {code}"))
}

fn backup(source: &Path, target: &Path) -> rusqlite::Result<()> {
    let input = Connection::open_with_flags(
        source,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    input.busy_timeout(Duration::from_secs(5))?;
    input.execute_batch("PRAGMA trusted_schema=OFF; BEGIN;")?;
    input.backup(MAIN_DB, target, NO_PROGRESS)
}

fn snapshot(source: &Path, work: &Path) -> io::Result<PathBuf> {
    let name = source
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| Error::other("Invalid history filename."))?;
    let target = work.join(name);
    backup(source, &target).map_err(database_error)?;
    Ok(target)
}

fn attach(db: &Connection, path: &Path, standalone: bool) -> io::Result<()> {
    let mut uri = Url::from_file_path(path).map_err(|_| Error::other("Invalid database path."))?;
    uri.set_query(Some(if standalone {
        "mode=ro&immutable=1"
    } else {
        "mode=ro"
    }));
    db.execute("ATTACH ?1 AS input", [uri.as_str()])
        .map_err(database_error)?;
    Ok(())
}

fn projects(work: &Path, histories: &[PathBuf], states: &[PathBuf]) -> io::Result<(i64, usize)> {
    let db = Connection::open(work.join("thread_projects.sqlite")).map_err(database_error)?;
    db.busy_timeout(Duration::from_secs(5))
        .map_err(database_error)?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF;
         CREATE TABLE threads(id TEXT PRIMARY KEY NOT NULL, cwd TEXT, source TEXT) STRICT;
         CREATE TEMP TABLE candidates(id TEXT, cwd TEXT, source TEXT, UNIQUE(id,cwd,source));",
    )
    .map_err(database_error)?;
    for file in histories {
        attach(&db, file, true)?;
        let check: String = db
            .query_row("PRAGMA input.quick_check", [], |r| r.get(0))
            .map_err(database_error)?;
        let populated: bool = db
            .query_row(
                "SELECT EXISTS(SELECT thread_id FROM input.thread_items)",
                [],
                |r| r.get(0),
            )
            .map_err(database_error)?;
        if check != "ok" || !populated {
            return Err(Error::other("Invalid or empty Codex history snapshot."));
        }
        db.execute_batch(
            "INSERT OR IGNORE INTO main.threads(id) SELECT DISTINCT thread_id FROM input.thread_items;
             DETACH input;"
        ).map_err(database_error)?;
    }
    let mut unavailable = 0;
    for file in states {
        if attach(&db, file, false).is_err() {
            unavailable += 1;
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
        db.execute_batch("DETACH input;").map_err(database_error)?;
        if result.is_err() {
            unavailable += 1;
        }
    }
    db.execute_batch(
        "UPDATE threads SET (cwd,source) =
           (SELECT cwd,source FROM candidates WHERE candidates.id=threads.id
            GROUP BY id HAVING count(*)=1);",
    )
    .map_err(database_error)?;
    let check: String = db
        .query_row("PRAGMA main.quick_check", [], |r| r.get(0))
        .map_err(database_error)?;
    if check != "ok" {
        return Err(Error::other("Invalid Codex project snapshot."));
    }
    let unmapped = db
        .query_row("SELECT count(*) FROM threads WHERE cwd IS NULL", [], |r| {
            r.get(0)
        })
        .map_err(database_error)?;
    Ok((unmapped, unavailable))
}

#[cfg(test)]
#[test]
fn live_inputs_are_read_only_and_never_created() {
    let work = tempfile::tempdir().unwrap();
    let source = work.path().join("input '?#.sqlite");
    let target = work.path().join("copy.sqlite");
    let db = Connection::open_in_memory().unwrap();
    assert!(backup(&source, &target).is_err());
    assert!(attach(&db, &source, false).is_err());
    assert!(!source.exists());
    Connection::open(&source)
        .unwrap()
        .execute_batch("CREATE TABLE threads(id TEXT);")
        .unwrap();
    attach(&db, &source, false).unwrap();
    assert!(db.is_readonly(c"input").unwrap());
    let error = db
        .execute("INSERT INTO input.threads VALUES ('test')", [])
        .unwrap_err();
    assert_eq!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::ReadOnly)
    );
}

impl Job {
    fn recover_collisions(&mut self, targets: &[PathBuf]) -> io::Result<()> {
        let mut collisions = Vec::new();
        for target in targets {
            if checked(target, false)? {
                collisions.push(target);
            }
        }
        if collisions.is_empty() {
            return Ok(());
        }
        let recovery = tempfile::Builder::new()
            .prefix("history-recovery-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&self.dir)?
            .keep();
        self.report.push_str(&format!(
            "History staging recovery directory: ~/.local/state/dotfiles/transcripts/{}\n",
            recovery.file_name().unwrap().to_string_lossy()
        ));
        for target in collisions {
            fs::rename(target, recovery.join(target.file_name().unwrap()))?;
        }
        Ok(())
    }

    pub(super) fn history(&mut self, home: &Path) -> io::Result<()> {
        let enabled = self.dir.join("codex-history").try_exists()?;
        if self.scheduled && !enabled {
            return Ok(());
        }
        if !enabled || !self.config.try_exists()? {
            return Err(Error::other(
                "Configure transcript backups and enable Codex history first.",
            ));
        }
        checked(&self.dir, true)?;
        let receipt = self.dir.join("history-uploaded");
        if self.scheduled && checked(&receipt, false)? && today(&receipt)? {
            return Ok(());
        }
        let _lock = Lock::at(
            self.dir.join("history.lock"),
            Duration::ZERO,
            std::thread::sleep,
        )?;
        let root = env::var_os("CODEX_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".codex"));
        let mut sources = vec![];
        let mut states = vec![];
        for entry in fs::read_dir(std::path::absolute(root)?)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if numbered(&name, "thread_history_", ".sqlite") {
                sources.push(entry.path());
            } else if numbered(&name, "state_", ".sqlite") {
                states.push(entry.path());
            }
        }
        if sources.is_empty() {
            return Err(Error::other("Codex history database missing."));
        }
        sources.sort();
        let staging = self.dir.join("history-staging");
        private_dir(&staging)?;
        let work = tempfile::tempdir_in(&staging)?;
        let mut files = sources
            .iter()
            .map(|source| snapshot(source, work.path()))
            .collect::<io::Result<Vec<_>>>()?;
        let (unmapped, unavailable) = projects(work.path(), &files, &states)?;
        files.push(work.path().join("thread_projects.sqlite"));
        let targets: Vec<_> = files
            .iter()
            .map(|file| staging.join(file.file_name().unwrap()))
            .collect();
        self.recover_collisions(&targets)?;
        let mut staged = Vec::new();
        for (file, target) in files.into_iter().zip(targets) {
            TempPath::try_from_path(file)?.persist_noclobber(&target)?;
            staged.push(TempPath::try_from_path(target)?);
        }
        work.close()?;
        output(
            self.restic()
                .args(["backup", "--tag", "codex-history"])
                .args(&staged),
        )?;
        store(&self.dir, "history-uploaded", b"")?;
        for file in staged {
            file.close()?;
        }
        self.report.push_str(&format!(
            "Uploaded verified Codex history: {unmapped} unmapped threads, {unavailable} unreadable state databases.\n"
        ));
        Ok(())
    }
}
