use super::*;
use rusqlite::{Connection, OpenFlags};
use std::env;
use std::os::unix::fs::{PermissionsExt, symlink};
use tempfile::{TempDir, tempdir};

#[test]
fn isolated_job() {
    let Some(args) = env::var_os("TRANSCRIPT_TEST_ARGS") else {
        return;
    };
    let home = env::current_dir().unwrap();
    assert_eq!(
        home,
        fs::canonicalize(env::var_os("HOME").unwrap()).unwrap()
    );
    let args = args
        .to_str()
        .unwrap()
        .split_whitespace()
        .map(String::from)
        .collect::<Vec<_>>();
    let result = run(&home, &args);
    fs::write("result", serde_json::to_vec(&result).unwrap()).unwrap();
}

struct Fixture {
    _tmp: TempDir,
    home: PathBuf,
    dir: PathBuf,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let dir = home.join(".local/state/dotfiles/transcripts");
        let root = home.join("custom 'codex? #");
        fs::create_dir(&root).unwrap();
        fs::create_dir(home.join("bin")).unwrap();
        fs::create_dir_all(home.join(".config/fnox")).unwrap();
        fs::write(home.join(".config/fnox/transcripts.toml"), "").unwrap();
        let stub = |name: &str, body: &str| {
            let path = home.join("bin").join(name);
            fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        };
        stub(
            "recall",
            r#"
echo "$1" >> calls
case "$1" in
 index) test ! -e fail-index ;;
 export) /bin/mkdir -p "$2"; echo fixture > "$2/recall-1.jsonl" ;;
 verify)
   test "$(/bin/cat "$2")" = fixture
   test ! -e fail-verify
   n=2
   if test -e empty; then n=0; fi
   echo '{"counts":{"session":1,"message":'$n'}}' ;;
 *) exit 2 ;;
esac"#,
        );
        stub(
            "fnox",
            r#"
test "$1 $2 $3 $4 $5" = "-c $HOME/.config/fnox/transcripts.toml exec -- restic"
shift 5
if test "$1" = snapshots; then
  test "$*" = "snapshots --no-lock --no-cache --json --host $(/bin/hostname)"
  exec /bin/cat snapshots
fi
test "$1 $2" = "backup --tag"
echo "$3" >> calls
test ! -e fail-upload
shift 3
for item in "$@"; do /bin/cp -R "$item" .; done"#,
        );
        Self {
            _tmp: tmp,
            home,
            dir,
            root,
        }
    }

    fn run(&self, args: &str) -> Result<String, (u8, String)> {
        let path = self.home.join("result");
        if path.exists() {
            fs::remove_file(&path).unwrap();
        }
        let result = Command::new(env::current_exe().unwrap())
            .args(["--exact", "transcripts::tests::isolated_job"])
            .current_dir(&self.home)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", self.home.join("bin"))
            .env("TMPDIR", &self.home)
            .env("CODEX_HOME", &self.root)
            .env("TRANSCRIPT_TEST_ARGS", args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn enable(&self, marker: &str) {
        fs::create_dir_all(&self.dir).unwrap();
        fs::write(self.dir.join(marker), "").unwrap();
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.home.join("calls")).unwrap()
    }
}

fn sql(file: &Path, query: &str) {
    Connection::open(file)
        .unwrap()
        .execute_batch(query)
        .unwrap();
}

fn restored(file: &Path) -> Connection {
    let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let check: String = db
        .query_one("PRAGMA quick_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(check, "ok");
    db
}

#[test]
fn scheduled_opt_ins_and_clean_restore() {
    let f = Fixture::new();
    let history = "--scheduled --history";
    f.run(history).unwrap();
    f.run("--scheduled").unwrap();
    assert!(!f.dir.exists());
    f.enable("codex-history");
    f.run(history).unwrap();
    fs::remove_file(f.dir.join("codex-history")).unwrap();
    f.enable("enabled");
    f.run(history).unwrap();
    assert!(f.run("--history").is_err());
    assert!(!f.home.join("calls").exists());
    f.enable("codex-history");
    symlink("state_5.sqlite", f.root.join("thread_history_9.sqlite")).unwrap();
    assert!(f.run(history).unwrap_err().1.contains("database missing"));
    sql(
        &f.root.join("thread_history_1.sqlite"),
        "CREATE TABLE thread_items(thread_id TEXT);
         INSERT INTO thread_items VALUES ('a'),('a'),('b'),('child'),('lost'),('conflict');",
    );
    sql(
        &f.root.join("state_5.sqlite"),
        r#"CREATE TABLE threads(id TEXT,cwd TEXT,source TEXT,title TEXT);
        INSERT INTO threads VALUES ('a','/one','cli','private'),('b','/two','vscode','private'),
        ('child','/two','{"subagent":{"other":"private"}}','private'),
        ('conflict','/one','cli','private'),('unrelated','/other','cli','private');"#,
    );
    sql(
        &f.root.join("state_4.sqlite"),
        "CREATE TABLE threads(id TEXT,cwd TEXT,source TEXT);
        INSERT INTO threads VALUES ('conflict','/two','cli'),('a','/one','cli');",
    );
    fs::write(f.root.join("state_3.sqlite"), "unreadable").unwrap();
    let report = f.run(history).unwrap();
    assert!(
        report.contains("2 unmapped threads, 1 unreadable"),
        "{report}"
    );
    assert!(
        f.run("--scheduled")
            .unwrap()
            .contains("Uploaded the verified transcript archive")
    );
    assert_eq!(f.run(history).unwrap(), "");
    assert_eq!(f.run("--scheduled").unwrap(), "");
    assert_eq!(
        f.calls(),
        "codex-history\nindex\nexport\nverify\ntranscripts\n"
    );
    assert_eq!(
        fs::read_dir(f.dir.join("history-staging")).unwrap().count(),
        0
    );
    for receipt in ["uploaded", "history-uploaded"] {
        assert_eq!(
            f.dir.join(receipt).metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    fs::remove_dir_all(&f.root).unwrap();
    assert_eq!(
        fs::read_to_string(f.home.join("recall/recall-1.jsonl")).unwrap(),
        "fixture\n"
    );
    let copy = restored(&f.home.join("thread_history_1.sqlite"));
    let count: i64 = copy
        .query_one("SELECT count(*) FROM thread_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 6);
    let map = f.home.join("thread_projects.sqlite");
    let projects = restored(&map);
    let rows = projects
        .prepare("SELECT id, cwd, source FROM threads ORDER BY id")
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        rows,
        [
            ("a".into(), Some("/one".into()), Some("cli".into())),
            ("b".into(), Some("/two".into()), Some("vscode".into())),
            ("child".into(), Some("/two".into()), Some("subagent".into())),
            ("conflict".into(), None, None),
            ("lost".into(), None, None),
        ]
    );
    assert!(!String::from_utf8_lossy(&fs::read(map).unwrap()).contains("private"));
}

#[test]
fn history_includes_only_committed_wal_rows() {
    let f = Fixture::new();
    f.enable("codex-history");
    let source = f.root.join("thread_history_1.sqlite");
    let writer = Connection::open(&source).unwrap();
    writer
        .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE thread_items(thread_id TEXT);")
        .unwrap();
    let error = f.run("--history").unwrap_err().1;
    assert!(error.contains("empty Codex"), "{error}");
    assert!(!f.dir.join("history.lock").exists());
    writer.execute_batch("INSERT INTO thread_items VALUES ('committed'); BEGIN; INSERT INTO thread_items VALUES ('pending');").unwrap();
    assert!(f.root.join("thread_history_1.sqlite-wal").exists());
    let state = Connection::open(f.root.join("state_1.sqlite")).unwrap();
    state
        .execute_batch(
            "PRAGMA journal_mode=WAL;
        CREATE TABLE threads(id TEXT,cwd TEXT,source TEXT);
        INSERT INTO threads VALUES ('committed','/saved','cli');
        BEGIN; UPDATE threads SET cwd='/pending';",
        )
        .unwrap();
    fs::write(f.home.join("fail-upload"), "").unwrap();
    assert!(f.run("--history").is_err());
    assert!(!f.dir.join("history-uploaded").exists());
    fs::remove_file(f.home.join("fail-upload")).unwrap();
    f.run("--history").unwrap();
    let copy = restored(&f.home.join("thread_history_1.sqlite"));
    let thread: String = copy
        .query_one("SELECT thread_id FROM thread_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(thread, "committed");
    let projects = restored(&f.home.join("thread_projects.sqlite"));
    let cwd: String = projects
        .query_one("SELECT cwd FROM threads", [], |r| r.get(0))
        .unwrap();
    assert_eq!(cwd, "/saved");
}

#[test]
fn scheduled_upload_requires_successful_verification_after_failure() {
    let f = Fixture::new();
    f.enable("enabled");
    fs::write(f.home.join("empty"), "").unwrap();
    assert!(f.run("").is_err());
    assert!(f.run("--scheduled").is_err());
    assert_eq!(f.calls(), "index\nexport\nverify\nverify\n");
    fs::remove_file(f.home.join("empty")).unwrap();
    f.run("--scheduled").unwrap();
    assert_eq!(
        f.calls(),
        "index\nexport\nverify\nverify\nverify\ntranscripts\n"
    );
}

#[test]
fn archive_failures_unlock_and_retry_upload() {
    let f = Fixture::new();
    f.enable("enabled");
    for flag in ["fail-index", "fail-verify", "empty", "fail-upload"] {
        fs::write(f.home.join(flag), "").unwrap();
        assert!(f.run("").is_err());
        assert!(!f.dir.join("lock").exists());
        assert!(!f.dir.join("uploaded").exists());
        fs::remove_file(f.home.join(flag)).unwrap();
    }
    f.run("--scheduled").unwrap();
    f.run("--scheduled").unwrap();
    assert_eq!(
        f.calls(),
        "index\nindex\nexport\nverify\nindex\nexport\nverify\nindex\nexport\nverify\ntranscripts\ntranscripts\n"
    );
}

#[test]
fn health_filters_by_host_age_and_paths() {
    let f = Fixture::new();
    assert!(f.run("--scheduled").unwrap().is_empty());
    f.enable("enabled");
    f.enable("codex-history");
    f.run("").unwrap();
    let now = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let host = String::from_utf8(output(&mut Command::new("/bin/hostname")).unwrap()).unwrap();
    let mut snapshot = serde_json::json!({"short_id":"abc", "hostname":host.trim(), "paths":[f.dir.join("recall")],
        "tags":["transcripts", "codex-history"], "time":now, "summary":{"data_added_packed":42}});
    let check = |snapshots: serde_json::Value| {
        fs::write(f.home.join("snapshots"), snapshots.to_string()).unwrap();
        f.run("--health")
    };
    assert!(
        check(serde_json::json!([snapshot]))
            .unwrap()
            .contains("added 42 bytes")
    );
    snapshot["paths"] = serde_json::json!([]);
    assert!(
        check(serde_json::json!([snapshot]))
            .unwrap_err()
            .1
            .contains("latest archive not backed up")
    );
    let mut stale = snapshot.clone();
    stale["time"] = "1970-01-01T00:00:00Z".into();
    snapshot["hostname"] = "other".into();
    for n in [2, 3] {
        fs::write(f.dir.join(format!("recall/recall-{n}.jsonl")), "fixture").unwrap();
    }
    let err = check(serde_json::json!([snapshot, stale])).unwrap_err().1;
    for issue in [
        "transcripts missing or stale",
        "codex-history missing or stale",
        "older archive has more",
    ] {
        assert!(err.contains(issue), "{err}");
    }
}
