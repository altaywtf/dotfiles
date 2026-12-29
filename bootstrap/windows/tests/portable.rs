use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

#[cfg(any(windows, target_os = "linux"))]
#[path = "portable/recall.rs"]
mod recall;

#[path = "portable/staging.rs"]
mod staging;

const DB: &str = ".local/share/opencode/opencode.db";
const CLAUDE: &str = ".claude/projects/p/one.jsonl";
const SESSION: &str = ".codex/sessions/2026/session.jsonl";
const ARCHIVED: &str = ".codex/archived_sessions/one.jsonl";
const HISTORY: &str = ".codex/thread_history_1.sqlite";
const MAP: &str = ".codex/thread_projects.sqlite";
const RECORDS: &[u8] = b"{\"text\":\"first\"}\r\n\n{\"text\":\"last\"}";

struct Fixture {
    dir: tempfile::TempDir,
    home: PathBuf,
    writer: Connection,
}

fn write(file: &Path, bytes: &[u8]) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, bytes).unwrap();
}

impl Fixture {
    fn new() -> Self {
        Self::in_dir(tempfile::tempdir().unwrap())
    }

    fn in_dir(dir: tempfile::TempDir) -> Self {
        let home = dir.path().join("synthetic #1 %20");
        for path in [CLAUDE, ARCHIVED] {
            write(&home.join(path), RECORDS);
        }
        for path in [
            ".codex/auth.json",
            ".codex/history.jsonl",
            ".claude/.credentials.json",
            ".claude/projects/p/config.json",
            ".local/share/opencode/auth.json",
            ".codex/thread_history_other.sqlite",
        ] {
            write(&home.join(path), b"excluded");
        }
        let writer = Connection::open(home.join(DB)).unwrap();
        writer.execute_batch(
            r#"PRAGMA journal_mode=WAL;
               CREATE TABLE credential(value);
               INSERT INTO credential VALUES('excluded');
               CREATE TABLE account(value);
               INSERT INTO account VALUES('excluded');
               CREATE TABLE session_v2(id,directory,parent_id,extra);
               INSERT INTO session_v2 VALUES('s','/',NULL,'excluded');
               CREATE TABLE session_message(id,session_id,seq,type,time_created,time_updated,data);
               INSERT INTO session_message VALUES('m','s',1,'user',1,1,'{"credentialID":"excluded","native":"excluded","text":"hello"}');
               CREATE TABLE session_part(session_id,message_id,ordinal,time_updated,data);
               INSERT INTO session_part VALUES('s','m',1,1,'{"native":"excluded","credentialID":"excluded","text":"part"}');
               BEGIN;
               INSERT INTO session_message VALUES('x','s',2,'assistant',2,2,'{}');"#,
        ).unwrap();
        Self { dir, home, writer }
    }

    fn cmd(&self, target: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dotfiles-windows"));
        cmd.env_clear();
        #[cfg(windows)]
        cmd.env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
        cmd.current_dir(self.dir.path())
            .env("USERPROFILE", &self.home)
            .env("HOME", &self.home)
            .env("TEMP", self.dir.path())
            .env("TMP", self.dir.path())
            .env("TMPDIR", self.dir.path())
            .args(["--portable-sources", target]);
        cmd
    }

    fn stage(&self, target: &str) -> Value {
        let out = self.cmd(target).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.stderr.is_empty());
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

fn rejected(output: Output, message: &str) {
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains(message) && !error.contains("excluded"),
        "{error}"
    );
}

fn restored(root: &Path, path: &str) -> Connection {
    Connection::open_with_flags(root.join(path), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

fn inventory(root: &Path, path: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(path).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            inventory(root, &path, files);
        } else {
            assert!(kind.is_file(), "Unexpected link or special file");
            let bytes = fs::read(&path).unwrap();
            assert!(!bytes.windows(8).any(|window| window == b"excluded"));
            files.push(path.strip_prefix(root).unwrap().to_owned());
        }
    }
}

struct Repository<'a> {
    exe: PathBuf,
    root: &'a Path,
}

impl<'a> Repository<'a> {
    fn init(root: &'a Path, exe: PathBuf) -> Self {
        assert!(exe.is_absolute());
        let repo = Self { exe, root };
        repo.run(root, &["init"]);
        repo
    }

    fn run(&self, cwd: &Path, args: &[&str]) -> String {
        // Never inherit repository locations, password commands or cloud config.
        let mut command = Command::new(&self.exe);
        command.env_clear();
        #[cfg(windows)]
        command.env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
        let output = command
            .current_dir(cwd)
            .env("RESTIC_PASSWORD", self.root.file_name().unwrap())
            .env("TEMP", self.root)
            .env("TMP", self.root)
            .env("TMPDIR", self.root)
            .args(["--no-cache", "--repo"])
            .arg(self.root.join("repository"))
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn backup(&self, source: &Path) -> String {
        let log = self.run(
            source,
            &["backup", "--json", "--tag", "transcript-sources", "."],
        );
        let summary: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
        summary["snapshot_id"].as_str().unwrap().to_owned()
    }

    fn restore(&self, id: &str, restore: &Path) {
        self.run(
            self.root,
            &[
                "restore",
                id,
                "--verify",
                "--target",
                restore.to_str().unwrap(),
            ],
        );
    }
}

fn restore_archive(root: &Path, restore: &Path) {
    if let Some(exe) = std::env::var_os("DOTFILES_TEST_RESTIC") {
        let repo = Repository::init(root, exe.into());
        let id = repo.backup(&root.join("stage"));
        repo.restore(&id, restore);
    } else {
        for args in [
            ["-cf", "backup.tar", "-C", "stage", "."].as_slice(),
            &["-xf", "backup.tar", "-C", "restore"],
        ] {
            assert!(
                Command::new(if cfg!(windows) { "tar.exe" } else { "tar" })
                    .current_dir(root)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }
}

#[test]
fn restore_committed_wal_and_only_portable_sources() {
    let f = Fixture::new();
    write(&f.home.join(SESSION), RECORDS);
    write(&f.home.join(".codex/sessions/empty.jsonl"), b"");
    let history = Connection::open(f.home.join(HISTORY)).unwrap();
    history
        .execute_batch(
            "PRAGMA journal_mode=WAL;
         CREATE TABLE thread_items(thread_id,body);
         INSERT INTO thread_items VALUES('a','hello'),('b','second'),('c','third');
         BEGIN; INSERT INTO thread_items VALUES('d','excluded');",
        )
        .unwrap();
    let state = Connection::open(f.home.join(".codex/state_1.sqlite")).unwrap();
    state
        .execute_batch(
            r#"PRAGMA journal_mode=WAL;
           CREATE TABLE threads(id,cwd,source);
           INSERT INTO threads VALUES('a','/project','{"subagent":"excluded"}'),
             ('b','/one','cli'),('b','/two','cli'),('c','/three','excluded'),
             ('unrelated','excluded','cli');"#,
        )
        .unwrap();
    write(&f.home.join(".codex/state_2.sqlite"), b"excluded");
    let expected =
        json!({"messages":1,"claude":1,"codex":2,"histories":1,"unavailable":1,"unmapped":1});
    assert_eq!(f.stage("stage"), expected);
    assert_eq!(f.stage("repeat"), expected);
    let root = f.dir.path();
    let restore = root.join("restore");
    fs::create_dir(&restore).unwrap();
    restore_archive(root, &restore);
    let mut files = vec![];
    inventory(&restore, &restore, &mut files);
    files.sort();
    let mut expected = [DB, CLAUDE, SESSION, ARCHIVED, HISTORY, MAP].map(PathBuf::from);
    expected.sort();
    assert_eq!(files, expected);
    for path in [CLAUDE, SESSION, ARCHIVED] {
        assert_eq!(fs::read(restore.join(path)).unwrap(), RECORDS);
    }
    let db = restored(&restore, DB);
    for table in ["credential", "account"] {
        assert!(db.prepare(&format!("SELECT * FROM {table}")).is_err());
    }
    let message: (String, String, String) = db.query_row(
        "SELECT s.directory,m.data,p.data FROM session_v2 s JOIN session_message m ON s.id=m.session_id
         JOIN session_part p ON m.id=p.message_id WHERE m.type='user' AND p.ordinal=1",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).unwrap();
    assert_eq!(
        message,
        (
            "/".into(),
            r#"{"text":"hello"}"#.into(),
            r#"{"text":"part"}"#.into()
        )
    );
    let map = restored(&restore, MAP);
    let projects: String = map.query_row(
        "SELECT group_concat(id || ':' || coalesce(cwd || ':' || source, '?'), ',' ORDER BY id) FROM threads",
        [], |r| r.get(0),
    ).unwrap();
    assert_eq!(projects, "a:/project:subagent,b:?,c:/three:unknown");
    let count: i64 = restored(&restore, HISTORY)
        .query_row("SELECT count(*) FROM thread_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 3);
    assert!(!f.writer.is_autocommit() && !history.is_autocommit());
}

#[test]
fn fresh_destination_default_locations_and_complete_records_required() {
    let f = Fixture::new();
    assert_eq!(
        f.stage("initial"),
        json!({"messages":1,"claude":1,"codex":1,"histories":0,"unavailable":0,"unmapped":0})
    );
    rejected(f.cmd("initial").output().unwrap(), "already exists");
    rejected(
        f.cmd("synthetic #1 %20/.claude/projects/stage")
            .output()
            .unwrap(),
        "outside the source",
    );
    assert_eq!(
        fs::read(f.dir.path().join("initial").join(ARCHIVED)).unwrap(),
        RECORDS
    );
    for name in ["CODEX_HOME", "XDG_DATA_HOME", "CLAUDE_CONFIG_DIR"] {
        rejected(
            f.cmd("custom")
                .env(name, f.home.join("other"))
                .output()
                .unwrap(),
            &format!("default {name}"),
        );
        assert!(!f.dir.path().join("custom").exists());
    }
    write(&f.home.join(ARCHIVED), b"{");
    rejected(
        f.cmd("partial-codex").output().unwrap(),
        "Incomplete transcript",
    );
    fs::remove_file(f.home.join(ARCHIVED)).unwrap();
    rejected(f.cmd("no-codex").output().unwrap(), "Missing transcript");
    let db = Connection::open(f.home.join(HISTORY)).unwrap();
    db.execute_batch("CREATE TABLE thread_items(thread_id)")
        .unwrap();
    rejected(f.cmd("empty").output().unwrap(), "empty Codex history");
    db.execute_batch("INSERT INTO thread_items VALUES('a')")
        .unwrap();
    let report = f.stage("history-only");
    assert_eq!(report["codex"], 0);
    assert_eq!(report["unmapped"], 1);
    fs::remove_file(f.home.join(CLAUDE)).unwrap();
    rejected(f.cmd("no-claude").output().unwrap(), "Missing transcript");
    write(&f.home.join(CLAUDE), b"{}\n{");
    rejected(f.cmd("partial").output().unwrap(), "Incomplete transcript");
    f.writer
        .execute_batch("ROLLBACK; DELETE FROM session_message;")
        .unwrap();
    rejected(f.cmd("no-messages").output().unwrap(), "Empty OpenCode");
}

fn link_transcripts(f: &Fixture) {
    let link = f.home.join(".claude/projects/link");
    let source = f.home.join(".codex");
    #[cfg(unix)]
    std::os::unix::fs::symlink(source, link).unwrap();
    #[cfg(windows)]
    assert!(Command::new("pwsh.exe")
        .args(["-NoProfile", "-Command", "New-Item -ItemType Junction -Path $env:LINK_PATH -Target $env:LINK_SOURCE -ErrorAction Stop | Out-Null"])
        .env("LINK_PATH", link).env("LINK_SOURCE", source).status().unwrap().success());
}

#[test]
fn linked_transcripts_are_rejected() {
    let f = Fixture::new();
    link_transcripts(&f);
    rejected(f.cmd("linked").output().unwrap(), "Linked transcript");
}
