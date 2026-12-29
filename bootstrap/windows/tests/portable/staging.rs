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
    check_stage(
        &f,
        "history",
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
