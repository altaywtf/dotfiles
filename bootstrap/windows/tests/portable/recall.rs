use super::*;
use std::collections::{BTreeMap, BTreeSet};

const CLAUDE_ID: &str = "00000000-0000-4000-a000-000000000001";
const PROMPT_ID: &str = "00000000-0000-4000-a000-000000000002";
const ACTIVE_ID: &str = "00000000-0000-4000-a000-000000000003";
const ARCHIVED_ID: &str = "00000000-0000-4000-a000-000000000004";
const TIME: &str = "2026-01-01T01:00:00.000Z";
const PINS: &str = include_str!("../../../../chezmoi/.chezmoitemplates/mise.toml");

fn pinned(var: &str, tool: &str) -> PathBuf {
    let path = PathBuf::from(std::env::var_os(var).expect("Supply both pinned test tools"));
    assert!(path.is_absolute());
    let pin = PINS
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(" = ")?;
            let name = key.trim_matches('"').rsplit('/').next()?;
            (name == tool).then(|| value.trim_matches('"'))
        })
        .unwrap();
    let output = Command::new(&path)
        .env_clear()
        .arg(if tool == "restic" {
            "version"
        } else {
            "--version"
        })
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .starts_with(&format!("{tool} {pin} "))
    );
    path
}

fn sources(f: &Fixture) -> Vec<PathBuf> {
    for file in [CLAUDE, ARCHIVED] {
        fs::remove_file(f.home.join(file)).unwrap();
    }
    let claude = PathBuf::from(format!(".claude/projects/p/{CLAUDE_ID}.jsonl"));
    let prompt = json!({
        "sessionId": CLAUDE_ID, "uuid": PROMPT_ID, "type":"user", "timestamp":TIME,
        "cwd":"/example", "message":{"role":"user","content":"claude prompt"}
    });
    write(&f.home.join(&claude), format!("{prompt}\n").as_bytes());
    let mut paths = vec![claude, DB.into()];
    for (directory, id, text) in [
        ("sessions/2026/01/01", ACTIVE_ID, "active prompt"),
        ("archived_sessions", ARCHIVED_ID, "archived prompt"),
    ] {
        let file = PathBuf::from(format!(
            ".codex/{directory}/rollout-2026-01-01T01-00-00-{id}.jsonl"
        ));
        let meta =
            json!({"timestamp": TIME, "type":"session_meta", "payload":{"id":id,"cwd":"/example"}});
        let message = json!({"timestamp":TIME, "type":"response_item","payload":{
            "type":"message","role":"user","content":[{"type":"input_text","text":text}]
        }});
        write(
            &f.home.join(&file),
            format!("{meta}\n{message}\n").as_bytes(),
        );
        paths.push(file);
    }
    paths.sort();
    paths
}

fn check_archive(path: &Path) -> BTreeMap<String, String> {
    let text = fs::read_to_string(path).unwrap();
    assert!(!text.contains("excluded"));
    let mut providers = BTreeMap::new();
    let mut sessions = BTreeMap::new();
    let mut messages = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for line in text.lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        let field = |key: &str| row[key].as_str().unwrap().to_owned();
        match field("type").as_str() {
            "source" => assert!(providers.insert(field("id"), field("provider")).is_none()),
            "session" => {
                let provider = providers[&field("source_id")].clone();
                assert!(
                    sessions
                        .insert(field("id"), (provider, field("native_id")))
                        .is_none()
                );
            }
            "message" => {
                let (provider, native) = &sessions[&field("session_id")];
                assert_eq!(row["role"], "user");
                assert_eq!(row["partial"], false);
                assert!(messages.insert(field("id"), field("session_id")).is_none());
                assert!(seen.insert((
                    provider.clone(),
                    native.clone(),
                    field("native_key"),
                    field("body")
                )));
            }
            "header" | "trailer" => {}
            other => panic!("Unexpected archive row {other}"),
        }
    }
    assert_eq!(providers.len(), 3);
    assert_eq!(sessions.len(), 4);
    assert_eq!(
        seen,
        BTreeSet::from(
            [
                ("claude_code", CLAUDE_ID, PROMPT_ID, "claude prompt"),
                ("codex", ACTIVE_ID, "line-1", "active prompt"),
                ("codex", ARCHIVED_ID, "line-1", "archived prompt"),
                ("opencode", "s", "m", "hello"),
            ]
            .map(|(p, s, k, b)| (
                p.to_owned(),
                s.to_owned(),
                k.to_owned(),
                b.to_owned()
            ))
        )
    );
    messages
}

#[test]
#[ignore = "requires pinned Recall and restic in an isolated Linux account"]
fn encrypted_restore_survives_recall_index_export_and_restore() {
    let f = Fixture::new();
    let root = f.dir.path();
    let recall = pinned("DOTFILES_TEST_RECALL", "recall");
    let restic = pinned("DOTFILES_TEST_RESTIC", "restic");
    let repo = Repository::init(root, restic);
    let expected = sources(&f);
    let report =
        json!({"messages":1,"claude":1,"codex":2,"histories":0,"unavailable":0,"unmapped":0});
    assert_eq!(f.stage("previous"), report);
    let previous = root.join("previous");
    let original: Vec<_> = expected
        .iter()
        .map(|file| fs::read(previous.join(file)).unwrap())
        .collect();
    let first = repo.backup(&previous);
    f.writer.execute_batch(
        r#"ROLLBACK; UPDATE session_message SET data='{"text":"hello","native":"excluded","credentialID":"excluded","generation":2}';
           BEGIN; INSERT INTO session_message VALUES('foreign','s',2,'user',2,2,'{"text":"excluded"}');"#,
    ).unwrap();
    assert_eq!(f.stage("stage"), report);
    let latest = repo.backup(&root.join("stage"));
    assert_ne!(first, latest);
    let home = root.join("restored");
    repo.restore(&latest, &home);
    let mut files = Vec::new();
    inventory(&home, &home, &mut files);
    files.sort();
    assert_eq!(files, expected);
    let generation: i64 = restored(&home, DB)
        .query_row(
            "SELECT json_extract(data,'$.generation') FROM session_message WHERE id='m'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(generation, 2);
    let run = |index: &str, args: &[&str]| {
        let output = Command::new(&recall)
            .env_clear()
            .current_dir(&home)
            .env("HOME", &home)
            .env("RECALL_HOME", root.join(index))
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let index = run("index", &["index"]);
    assert_eq!(index["uncovered"], json!([]));
    let sources = index["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 3);
    for source in sources {
        assert_eq!(source["complete"], true);
        assert_eq!(source["gap_count"], 0);
        assert!(Path::new(source["root"].as_str().unwrap()).starts_with(&home));
    }
    let export = root.join("export");
    let archive = run("index", &["export", export.to_str().unwrap()]);
    assert_eq!(
        archive["counts"],
        json!({"source":3,"session":4,"message":4})
    );
    let file = archive["path"].as_str().unwrap();
    assert_eq!(Path::new(file).parent(), Some(export.as_path()));
    assert_eq!(run("index", &["verify", file]), archive);
    let messages = check_archive(Path::new(file));
    let second = root.join("second");
    assert_eq!(
        run(
            "index",
            &["restore", file, "--to", second.to_str().unwrap()]
        ),
        archive
    );
    let again = run("second", &["export", root.join("again").to_str().unwrap()]);
    assert_eq!(again["counts"], archive["counts"]);
    assert_eq!(
        check_archive(Path::new(again["path"].as_str().unwrap())),
        messages
    );

    let prior = root.join("prior-restore");
    repo.restore(&first, &prior);
    for (file, bytes) in expected.iter().zip(original) {
        assert_eq!(fs::read(previous.join(file)).unwrap(), bytes);
        assert_eq!(fs::read(prior.join(file)).unwrap(), bytes);
    }
}
