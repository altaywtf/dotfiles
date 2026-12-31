use super::*;
mod scheduled;
#[path = "../../tests/support/sqlite.rs"]
mod sqlite;
use sqlite::{Writer, restored};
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
    if home.join("interrupt").exists() {
        fs::write("worker", std::process::id().to_string()).unwrap();
    }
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
if test "$1" = snapshot; then
  if test -e stop-history; then /bin/rm .local/state/dotfiles/transcripts/codex-history; fi
  exec "$REAL_RECALL" "$@"
fi
echo "$1" >> calls
if test -e "leak-$1"; then echo private-stdout; echo private-stderr >&2; exit 1; fi
case "$1" in
 index) test ! -e fail-index ;;
 export) /bin/mkdir -p "$2"; echo fixture > "$2/recall-1.jsonl" ;;
 verify)
   if test -e check-owner; then
     /bin/cp .local/state/dotfiles/transcripts/lock/owner.json observed-owner
   fi
   test "$(/bin/cat "$2")" = fixture
   if test -e replace-export; then
     /bin/mv replace-export "$2"
   fi
   if test -e stop-archive; then /bin/rm .local/state/dotfiles/transcripts/enabled; fi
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
if test "$1" != backup; then echo "$1" >> queries; fi
if test "$1" = ls; then
  test "$1 $2 $3 $4" = "ls --no-lock --no-cache --json"
  test "$5" = abc || test "$5" = aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
  exec /bin/cat listing
fi
if test "$1" = snapshots; then
  test "$*" = "snapshots --no-lock --no-cache --json --host $(/bin/hostname)"
  if test -e rotate; then
    dir=.local/state/dotfiles/transcripts
    /bin/mkdir "$dir/lock"
    echo next > "$dir/recall/recall-1.jsonl"
    /bin/rmdir "$dir/lock"
  fi
  exec /bin/cat snapshots
fi
test "$1 $2" = "backup --tag"
if test "${4-}" = --json; then
  tag=$3
  shift 4
  set -- backup --tag "$tag" "$@"
  if test ! -e missing-summary; then
    echo '{"message_type":"summary","snapshot_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}'
  fi
fi
if test "$3" = transcripts; then
  (shift 3; printf '%s\n' "$@") > archive-paths
  /bin/mkdir -p recall
  destination=recall
else
  destination=.
fi
echo "$3" >> calls
if test "$3" = codex-history; then
  (shift 3; printf '%s\n' "$@") > paths
  if test -e stop-after-history; then /bin/rm .local/state/dotfiles/transcripts/enabled; fi
  if test -e reconfigure; then /bin/mv reconfigure .config/fnox/transcripts.toml; fi
  if test -e interrupt; then
    test "$PPID" = "$(/bin/cat worker)"
    kill -KILL "$PPID"
    exit 1
  fi
fi
if test -e fail-upload; then
  echo private-stdout
  /bin/cat fail-upload >&2
  exit 1
fi
shift 3
for item in "$@"; do /bin/cp -R "$item" "$destination/"; done"#,
        );
        Self {
            _tmp: tmp,
            home,
            dir,
            root,
        }
    }

    fn invoke(&self, args: &str) -> std::process::Output {
        self.invoke_test("transcripts::tests::isolated_job", args)
    }

    fn invoke_test(&self, test: &str, args: &str) -> std::process::Output {
        let recall = env::split_paths(&env::var_os("PATH").unwrap())
            .map(|dir| dir.join("recall"))
            .find(|path| path.is_absolute() && path.is_file())
            .unwrap_or_default();
        Command::new(env::current_exe().unwrap())
            .args(["--exact", test])
            .current_dir(&self.home)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", self.home.join("bin"))
            .env("TMPDIR", &self.home)
            .env(
                "CODEX_HOME",
                if self.home.join("default-root").exists() {
                    Path::new("")
                } else {
                    &self.root
                },
            )
            .env("REAL_RECALL", recall)
            .env("TRANSCRIPT_TEST_ARGS", args)
            .output()
            .unwrap()
    }

    fn run(&self, args: &str) -> Result<String, (u8, String)> {
        let path = self.home.join("result");
        if path.exists() {
            fs::remove_file(&path).unwrap();
        }
        let result = self.invoke(args);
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
    Writer::open(file).unwrap().execute_batch(query).unwrap();
}

#[test]
fn child_failures_report_only_known_safe_categories() {
    for (stderr, expected) in [
        (
            "Fatal: client.PutObject: AccessDenied at /private/path",
            "access denied",
        ),
        (
            "Fatal: client.PutObject: SignatureDoesNotMatch at /private/path",
            "request signature mismatch",
        ),
        (
            "Fatal: InvalidAccessKeyId at /private/path",
            "invalid access key id",
        ),
        (
            "ExpiredToken: security token included in the request is invalid",
            "credentials expired",
        ),
        (
            "InvalidClientTokenId: The security token included in the request is invalid",
            "credentials invalid or expired",
        ),
        ("Fatal: RequestTimeTooSkewed at /private/path", "clock skew"),
        ("Fatal: NoSuchBucket at /private/path", "bucket not found"),
        (
            "Fatal: context deadline exceeded at /private/path",
            "timeout",
        ),
        (
            "Fatal: connection reset by peer at /private/path",
            "connection reset by peer",
        ),
        (
            "x509: certificate signed by unknown authority at /private/path",
            "certificate verification failed",
        ),
    ] {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "printf '%s' \"$1\" >&2; exit 1", "sh", stderr]);
        let error = command_output(&mut command, Some("transcripts upload"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("(reported: {expected})")),
            "{error}"
        );
        assert!(!error.contains("private"), "{error}");
    }

    let mut command = Command::new("/bin/sh");
    command.args([
        "-c",
        "printf '%s' \"$1\" >&2; exit 1",
        "sh",
        "private-unknown",
    ]);
    let error = command_output(&mut command, Some("transcripts upload"))
        .unwrap_err()
        .to_string();
    assert!(
        !error.contains("reported:") && !error.contains("private"),
        "{error}"
    );
}

#[test]
fn recall_failures_name_the_step_without_output() {
    for step in ["index", "export", "verify"] {
        let f = Fixture::new();
        f.enable("enabled");
        fs::write(f.home.join(format!("leak-{step}")), "").unwrap();
        let (_, error) = f.run("--scheduled").unwrap_err();
        assert!(
            error.contains(&format!(
                "transcript {step}: recall failed (exit status: 1)"
            )),
            "{error}"
        );
        assert!(!error.contains("private"), "{error}");
    }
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
    assert!(f.run(history).unwrap_err().1.contains("recall failed"));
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
    assert_eq!(
        restored(
            &f.home.join("thread_history_1.sqlite"),
            "SELECT count(*) FROM thread_items"
        )
        .unwrap(),
        "6\n"
    );
    let map = f.home.join("thread_projects.sqlite");
    let rows = restored(
        &map,
        "SELECT id, quote(cwd), quote(source) FROM threads ORDER BY id",
    )
    .unwrap();
    assert_eq!(
        rows,
        "a|'/one'|'cli'\nb|'/two'|'vscode'\nchild|'/two'|'subagent'\nconflict|NULL|NULL\nlost|NULL|NULL\n"
    );
    assert!(!String::from_utf8_lossy(&fs::read(map).unwrap()).contains("private"));
}

#[test]
fn history_includes_only_committed_wal_rows() {
    let f = Fixture::new();
    f.enable("codex-history");
    let source = f.root.join("thread_history_1.sqlite");
    let mut writer = Writer::open(&source).unwrap();
    writer
        .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE thread_items(thread_id TEXT);")
        .unwrap();
    let error = f.run("--history").unwrap_err().1;
    assert!(error.contains("recall failed"), "{error}");
    assert!(!f.dir.join("history.lock").exists());
    writer.execute_batch("INSERT INTO thread_items VALUES ('committed'); BEGIN; INSERT INTO thread_items VALUES ('pending');").unwrap();
    assert!(f.root.join("thread_history_1.sqlite-wal").exists());
    let mut state = Writer::open(f.root.join("state_1.sqlite")).unwrap();
    state
        .execute_batch(
            "PRAGMA journal_mode=WAL;
        CREATE TABLE threads(id TEXT,cwd TEXT,source TEXT);
        INSERT INTO threads VALUES ('committed','/saved','cli');
        BEGIN; UPDATE threads SET cwd='/pending';",
        )
        .unwrap();
    fs::write(f.home.join("fail-upload"), "").unwrap();
    let (_, error) = f.run("--history").unwrap_err();
    assert!(
        error.contains("codex-history upload: fnox failed"),
        "{error}"
    );
    assert!(!f.dir.join("history-uploaded").exists());
    fs::remove_file(f.home.join("fail-upload")).unwrap();
    f.run("--history").unwrap();
    assert_eq!(
        restored(
            &f.home.join("thread_history_1.sqlite"),
            "SELECT thread_id FROM thread_items"
        )
        .unwrap(),
        "committed\n"
    );
    assert_eq!(
        restored(
            &f.home.join("thread_projects.sqlite"),
            "SELECT cwd FROM threads"
        )
        .unwrap(),
        "/saved\n"
    );
}

#[test]
fn history_cleans_staging_after_failed_upload_and_receipt() {
    let f = Fixture::new();
    f.enable("codex-history");
    sql(
        &f.root.join("thread_history_1.sqlite"),
        "CREATE TABLE thread_items(thread_id TEXT); INSERT INTO thread_items VALUES ('test');",
    );
    let staging = f.dir.join("history-staging");
    fs::create_dir(&staging).unwrap();
    let foreign = staging.join("foreign.sqlite");
    fs::write(&foreign, "preserve").unwrap();
    let failed = f.home.join("fail-upload");
    fs::write(&failed, "").unwrap();
    let receipt = f.dir.join("history-uploaded");
    for attempt in 0..2 {
        if attempt == 1 {
            fs::remove_file(&failed).unwrap();
            fs::create_dir(&receipt).unwrap();
        }
        assert!(f.run("--history").is_err());
        assert_eq!(
            fs::read_to_string(f.home.join("paths")).unwrap(),
            format!(
                "{0}/thread_history_1.sqlite\n{0}/thread_projects.sqlite\n",
                staging.display()
            )
        );
        assert_eq!(fs::read_to_string(&foreign).unwrap(), "preserve");
        assert_eq!(fs::read_dir(&staging).unwrap().count(), 1);
        assert!(!receipt.is_file());
        assert!(!f.dir.join("history.lock").exists());
    }
    assert_eq!(f.calls(), "codex-history\ncodex-history\n");
}

#[test]
fn history_retries_killed_upload_and_preserves_legacy_copies() {
    use std::os::unix::process::ExitStatusExt;
    let f = Fixture::new();
    f.enable("enabled");
    f.enable("codex-history");
    let source = f.root.join("thread_history_1.sqlite");
    sql(
        &source,
        "CREATE TABLE thread_items(thread_id TEXT); INSERT INTO thread_items VALUES ('before');",
    );
    let interrupt = f.home.join("interrupt");
    fs::write(&interrupt, "").unwrap();
    let args = "--scheduled --history";
    assert_eq!(f.invoke(args).status.signal(), Some(9));
    fs::remove_file(interrupt).unwrap();
    let staging = f.dir.join("history-staging");
    assert!(f.dir.join("history.lock").exists());
    let old = fs::read(staging.join("thread_history_1.sqlite")).unwrap();
    let projects = fs::read(staging.join("thread_projects.sqlite")).unwrap();
    sql(&source, "INSERT INTO thread_items VALUES ('after');");
    sql(
        &f.root.join("thread_history_2.sqlite"),
        "CREATE TABLE thread_items(thread_id TEXT); INSERT INTO thread_items VALUES ('new');",
    );
    fs::write(staging.join("thread_history_2.sqlite"), "legacy").unwrap();
    fs::write(staging.join("foreign.sqlite"), "unrelated").unwrap();
    let report = f.run(args).unwrap();
    assert_eq!(
        fs::read_to_string(f.home.join("paths")).unwrap(),
        format!(
            "{0}/thread_history_1.sqlite\n{0}/thread_history_2.sqlite\n{0}/thread_projects.sqlite\n",
            staging.display()
        )
    );
    let recovery = fs::read_dir(&f.dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("history-recovery-")
        })
        .unwrap();
    assert!(report.contains(recovery.file_name().unwrap().to_str().unwrap()));
    assert_eq!(
        recovery.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::read(recovery.join("thread_history_1.sqlite")).unwrap(),
        old
    );
    assert_eq!(
        fs::read(recovery.join("thread_projects.sqlite")).unwrap(),
        projects
    );
    assert_eq!(
        fs::read(recovery.join("thread_history_2.sqlite")).unwrap(),
        b"legacy"
    );
    assert_eq!(
        fs::read(staging.join("foreign.sqlite")).unwrap(),
        b"unrelated"
    );
    assert_eq!(fs::read_dir(staging).unwrap().count(), 1);
    assert_eq!(
        restored(
            &f.home.join("thread_history_1.sqlite"),
            "SELECT count(*) FROM thread_items"
        )
        .unwrap(),
        "2\n"
    );
    assert!(f.dir.join("history-uploaded").exists());
    assert!(!f.dir.join("history.lock").exists());
}

#[test]
fn history_rejects_unsafe_collisions_before_moving_any_files() {
    let f = Fixture::new();
    f.enable("codex-history");
    sql(
        &f.root.join("thread_history_1.sqlite"),
        "CREATE TABLE thread_items(thread_id TEXT); INSERT INTO thread_items VALUES ('test');",
    );
    let staging = f.dir.join("history-staging");
    fs::create_dir(&staging).unwrap();
    let existing = staging.join("thread_history_1.sqlite");
    fs::write(&existing, "other").unwrap();
    let foreign = staging.join("thread_projects.sqlite");
    let original = f.home.join("original");
    fs::write(&original, "preserve").unwrap();
    for kind in ["symlink", "hardlink", "writable"] {
        match kind {
            "symlink" => symlink(&original, &foreign).unwrap(),
            "hardlink" => fs::hard_link(&original, &foreign).unwrap(),
            _ => {
                fs::write(&foreign, "preserve").unwrap();
                fs::set_permissions(&foreign, fs::Permissions::from_mode(0o666)).unwrap();
            }
        }
        assert!(f.run("--history").unwrap_err().1.contains("unsafe path"));
        assert_eq!(fs::read_to_string(&existing).unwrap(), "other");
        assert_eq!(fs::read_to_string(&foreign).unwrap(), "preserve");
        fs::remove_file(&foreign).unwrap();
    }
    assert_eq!(fs::read_to_string(original).unwrap(), "preserve");
    assert!(!f.home.join("calls").exists());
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
fn upload_names_only_verified_exports_and_keeps_unrelated_files_local() {
    let f = Fixture::new();
    let dir = f.dir.join("recall");
    fs::create_dir_all(dir.join("nested")).unwrap();
    let old = dir.join("recall-0.jsonl");
    let latest = dir.join("recall-1.jsonl");
    fs::write(&old, "fixture\n").unwrap();
    for name in [
        ".lock",
        "credentials",
        "recall-a.jsonl",
        "nested/recall-2.jsonl",
    ] {
        fs::write(dir.join(name), "excluded").unwrap();
    }
    symlink(dir.join("credentials"), dir.join("link")).unwrap();
    f.run("").unwrap();
    assert_eq!(f.calls(), "index\nexport\nverify\nverify\ntranscripts\n");
    assert_eq!(
        fs::read_to_string(f.home.join("archive-paths")).unwrap(),
        format!("{}\n{}\n", old.display(), latest.display())
    );
    assert_eq!(fs::read_dir(f.home.join("recall")).unwrap().count(), 2);
    assert_eq!(
        fs::read_to_string(dir.join("credentials")).unwrap(),
        "excluded"
    );
    assert!(dir.join("link").is_symlink());
    assert_eq!(fs::read_to_string(old).unwrap(), "fixture\n");
}

#[test]
fn replacement_during_verification_cancels_the_backup() {
    let f = Fixture::new();
    fs::write(f.home.join("replace-export"), "excluded").unwrap();
    assert!(
        f.run("")
            .unwrap_err()
            .1
            .contains("changed during verification")
    );
    assert!(!f.home.join("archive-paths").exists());
    assert!(!f.dir.join("uploaded").exists());
}

#[test]
fn invalid_or_linked_numbered_exports_never_reach_restic() {
    for link in [false, true] {
        let f = Fixture::new();
        let dir = f.dir.join("recall");
        fs::create_dir_all(&dir).unwrap();
        let old = dir.join("recall-0.jsonl");
        let excluded = f.home.join("excluded");
        fs::write(&excluded, "excluded").unwrap();
        if link {
            symlink(&excluded, &old).unwrap();
        } else {
            fs::write(&old, "unverified").unwrap();
        }
        assert!(f.run("").is_err());
        assert!(!f.home.join("archive-paths").exists());
        assert!(!f.dir.join("uploaded").exists());
        assert_eq!(fs::read_to_string(&excluded).unwrap(), "excluded");
        fs::remove_file(old).unwrap();
        f.enable("enabled");
        f.run("--scheduled").unwrap();
        assert!(f.dir.join("uploaded").exists());
    }
}

#[test]
fn manual_export_without_remote_stays_local_until_both_opt_ins() {
    let f = Fixture::new();
    let config = f.home.join(".config/fnox/transcripts.toml");
    fs::remove_file(&config).unwrap();
    assert_eq!(f.run("--scheduled").unwrap(), "");
    assert!(!f.home.join("calls").exists());
    assert!(
        f.run("")
            .unwrap()
            .contains("1 conversations and 2 messages")
    );
    assert!(f.dir.join("recall/recall-1.jsonl").is_file());
    assert_eq!(f.run("--scheduled").unwrap(), "");
    f.enable("enabled");
    assert_eq!(f.run("--scheduled").unwrap(), "");
    assert_eq!(f.calls(), "index\nexport\nverify\n");
    assert!(!f.dir.join("uploaded").exists());
    fs::write(config, "").unwrap();
    fs::write(f.home.join("fail-upload"), "").unwrap();
    assert!(f.run("--scheduled").is_err());
    assert!(!f.dir.join("uploaded").exists());
    fs::remove_file(f.home.join("fail-upload")).unwrap();
    f.run("--scheduled").unwrap();
    f.run("--scheduled").unwrap();
    assert_eq!(
        f.calls(),
        "index\nexport\nverify\nverify\ntranscripts\nverify\ntranscripts\n"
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
        "index\nindex\nexport\nverify\nindex\nexport\nverify\nindex\nexport\nverify\ntranscripts\nverify\ntranscripts\n"
    );
}

#[test]
fn archive_lock_waits_for_the_active_writer() {
    let f = Fixture::new();
    f.enable("enabled");
    let mut writer = Some(archive_lock(&f.dir, |_| panic!("unexpected wait")).unwrap());
    let guard = archive_lock(&f.dir, |delay| {
        assert!(!delay.is_zero());
        drop(writer.take().expect("writer should be holding the lock"));
    })
    .unwrap();
    assert!(writer.is_none());
    assert!(f.dir.join("lock/owner.json").is_file());
    drop(guard);
    assert!(!f.dir.join("lock").exists());
}

#[test]
fn health_reclaims_stale_writer_and_verifies_under_lock() {
    let f = Fixture::new();
    f.enable("enabled");
    f.run("").unwrap();
    let lock = f.dir.join("lock");
    fs::create_dir(&lock).unwrap();
    let stale = r#"{"pid":1,"bootTime":0}"#;
    fs::write(lock.join("owner.json"), stale).unwrap();
    fs::write(f.home.join("check-owner"), "").unwrap();
    let host = String::from_utf8(output(&mut Command::new("/bin/hostname")).unwrap()).unwrap();
    let snapshot = serde_json::json!([{"short_id":"abc","hostname":host.trim(),"paths":[f.dir.join("recall")],
        "tags":["transcripts"],"time":(time::OffsetDateTime::now_utc()-time::Duration::hours(1))
            .format(&time::format_description::well_known::Rfc3339).unwrap()}]);
    fs::write(f.home.join("snapshots"), snapshot.to_string()).unwrap();
    let error = f.run("--health").unwrap_err().1;
    assert!(error.contains("latest archive not backed up"), "{error}");
    assert_ne!(
        fs::read_to_string(f.home.join("observed-owner")).unwrap(),
        stale
    );
    assert!(!lock.exists());
}

#[test]
fn health_releases_writer_before_remote_query_and_rejects_changed_exports() {
    let f = Fixture::new();
    f.enable("enabled");
    f.run("").unwrap();
    fs::write(f.home.join("rotate"), "").unwrap();
    let host = String::from_utf8(output(&mut Command::new("/bin/hostname")).unwrap()).unwrap();
    let snapshot = serde_json::json!([{"short_id":"abc","hostname":host.trim(),"paths":[f.dir.join("recall")],
        "tags":["transcripts"],"time":time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339).unwrap()}]);
    fs::write(f.home.join("snapshots"), snapshot.to_string()).unwrap();
    let error = f.run("--health").unwrap_err().1;
    assert!(
        error.contains("archive changed during health check"),
        "{error}"
    );
    assert_eq!(
        fs::read(f.dir.join("recall/recall-1.jsonl")).unwrap(),
        b"next\n"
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
    snapshot["paths"] = serde_json::json!([f.dir.join("recall/recall-1.jsonl")]);
    check(serde_json::json!([snapshot])).unwrap();
    let old = f.dir.join("recall/recall-0.jsonl");
    fs::write(&old, "fixture\n").unwrap();
    assert!(
        check(serde_json::json!([snapshot]))
            .unwrap_err()
            .1
            .contains("latest archive not backed up")
    );
    snapshot["paths"] = serde_json::json!([old, f.dir.join("recall/recall-1.jsonl")]);
    check(serde_json::json!([snapshot])).unwrap();
    fs::remove_file(old).unwrap();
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
