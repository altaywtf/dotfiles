use super::*;

fn check_stage(f: &Fixture, target: &str, expected: Value) {
    assert_eq!(f.stage(target), expected);
    let mut paths = vec![DB, CLAUDE, ARCHIVED];
    if expected["histories"] == 1 {
        paths.extend([HISTORY, MAP]);
    }
    let mut expected_files: Vec<_> = paths.into_iter().map(PathBuf::from).collect();
    expected_files.sort();
    let root = f.dir.path().join(target);
    let mut files = Vec::new();
    inventory(&root, &root, &mut files);
    files.sort();
    assert_eq!(files, expected_files);
    for path in [CLAUDE, ARCHIVED] {
        assert_eq!(fs::read(root.join(path)).unwrap(), RECORDS);
    }
    let db = restored(&root, DB);
    for table in ["credential", "account"] {
        assert!(db.prepare(&format!("SELECT * FROM {table}")).is_err());
    }
    for (query, rows) in [
        (
            "SELECT json_group_array(json_array(id,directory,parent_id)) FROM session_v2",
            json!([["s", "/", null]]),
        ),
        (
            "SELECT json_group_array(json_array(id,session_id,seq,type,time_created,time_updated,data)) FROM session_message",
            json!([["m", "s", 1, "user", 1, 1, r#"{"text":"hello"}"#]]),
        ),
        (
            "SELECT json_group_array(json_array(session_id,message_id,ordinal,time_updated,data)) FROM session_part",
            json!([["s", "m", 1, 1, "{}"]]),
        ),
    ] {
        let result: String = db.query_row(query, [], |r| r.get(0)).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&result).unwrap(), rows);
    }
    if expected["histories"] == 1 {
        let thread: String = restored(&root, HISTORY)
            .query_row("SELECT thread_id FROM thread_items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(thread, "a");
        let map: String = restored(&root, MAP)
            .query_row(
                "SELECT id FROM threads WHERE cwd IS NULL AND source IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(map, "a");
    }
}

#[test]
fn staging_preserves_portable_schema_and_error_order() {
    let f = Fixture::new();
    f.writer
        .execute_batch(
            r#"ROLLBACK;
           UPDATE session_part SET data='{"native":"excluded"}';
           BEGIN; INSERT INTO session_message VALUES('x','s',2,'assistant',2,2,'{}');"#,
        )
        .unwrap();
    check_stage(
        &f,
        "copy",
        json!({"messages":1,"claude":1,"codex":1,"histories":0,"unavailable":0,"unmapped":0}),
    );
    rejected(f.cmd("copy").output().unwrap(), "already exists");
    rejected(
        f.cmd("custom")
            .env("CODEX_HOME", f.home.join("other"))
            .output()
            .unwrap(),
        "default CODEX_HOME",
    );
    Connection::open(f.home.join(HISTORY))
        .unwrap()
        .execute_batch("CREATE TABLE thread_items(thread_id); INSERT INTO thread_items VALUES('a')")
        .unwrap();
    write(&f.home.join(".codex/state_5.sqlite"), b"invalid");
    let absolute = f.dir.path().join("history stage #2 %20");
    check_stage(
        &f,
        absolute.to_str().unwrap(),
        json!({"messages":1,"claude":1,"codex":1,"histories":1,"unavailable":1,"unmapped":1}),
    );

    fs::remove_file(f.home.join(CLAUDE)).unwrap();
    for (name, message) in [
        ("missing", "Missing transcript"),
        ("partial", "Incomplete transcript"),
        ("linked", "Linked transcript"),
    ] {
        match name {
            "partial" => write(&f.home.join(ARCHIVED), b"{"),
            "linked" => link_transcripts(&f),
            _ => {}
        }
        rejected(f.cmd(name).output().unwrap(), message);
    }
}

fn close_opencode(f: &mut Fixture) {
    // Windows refuses to lock or move the database while the fixture has it open.
    f.writer = Connection::open_in_memory().unwrap();
}

fn while_unreadable(path: &Path, check: impl FnOnce()) {
    #[cfg(windows)]
    let lock = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::File::options()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap()
    };
    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::PermissionsExt;
        let original = fs::metadata(path).unwrap().permissions();
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        original
    };
    assert!(fs::File::open(path).is_err(), "source still readable");
    check();
    #[cfg(windows)]
    drop(lock);
    #[cfg(unix)]
    fs::set_permissions(path, permissions).unwrap();
}

#[test]
fn unreadable_sources_fail_and_need_a_fresh_destination() {
    let mut f = Fixture::new();
    #[cfg(unix)]
    {
        // Some containers can read mode 000 files even without UID 0.
        use std::os::unix::fs::OpenOptionsExt;
        let probe = f.dir.path().join("permission-probe");
        fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o000)
            .open(&probe)
            .unwrap();
        match fs::File::open(probe) {
            Ok(_) => {
                eprintln!("Skipping permission checks: this account can read mode 000 files");
                return;
            }
            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied),
        }
    }
    close_opencode(&mut f);
    Connection::open(f.home.join(HISTORY))
        .unwrap()
        .execute_batch("CREATE TABLE thread_items(thread_id); INSERT INTO thread_items VALUES('a')")
        .unwrap();
    let state = f.home.join(".codex/state_5.sqlite");
    Connection::open(&state)
        .unwrap()
        .execute_batch(
            "CREATE TABLE threads(id,cwd,source); INSERT INTO threads VALUES('a','/project','cli')",
        )
        .unwrap();
    for (name, path, message) in [
        ("opencode", DB, "unable to open database"),
        ("claude", CLAUDE, "os error"),
        ("codex", ARCHIVED, "os error"),
        ("history", HISTORY, "unable to open database"),
    ] {
        let source = f.home.join(path);
        let original = fs::read(&source).unwrap();
        while_unreadable(&source, || {
            rejected(f.cmd(name).output().unwrap(), message);
        });
        assert!(fs::read(&source).unwrap() == original, "{name} changed");
        // The failed directory may hold a partial stage, so it is never reused.
        rejected(f.cmd(name).output().unwrap(), "already exists");
    }
    let report = |unavailable: i64, unmapped: i64| {
        json!({"messages":1,"claude":1,"codex":1,"histories":1,
               "unavailable":unavailable,"unmapped":unmapped})
    };
    // Unreadable project state succeeds, so callers must inspect the counts.
    while_unreadable(&state, || assert_eq!(f.stage("state"), report(1, 1)));
    assert_eq!(f.stage("retry"), report(0, 0));
}

#[test]
fn every_client_must_be_present() {
    let mut f = Fixture::new();
    close_opencode(&mut f);
    let away = f.dir.path().join("away");
    for (name, path, message) in [
        (
            "no-opencode",
            ".local/share/opencode",
            "regular transcript database",
        ),
        ("no-claude", ".claude", "Missing transcript"),
        ("no-codex", ".codex", "os error"),
    ] {
        let source = f.home.join(path);
        fs::rename(&source, &away).unwrap();
        rejected(f.cmd(name).output().unwrap(), message);
        fs::rename(&away, &source).unwrap();
    }
    f.stage("complete");
}
