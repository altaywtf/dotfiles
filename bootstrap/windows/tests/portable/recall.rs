use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};

const CLAUDE_ID: &str = "00000000-0000-4000-a000-000000000001";
const PROMPT_ID: &str = "00000000-0000-4000-a000-000000000002";
const ACTIVE_ID: &str = "00000000-0000-4000-a000-000000000003";
const ARCHIVED_ID: &str = "00000000-0000-4000-a000-000000000004";
const TIME: &str = "2026-01-01T01:00:00.000Z";
const PINS: &str = include_str!("../../../../chezmoi/.chezmoitemplates/mise.toml");
const ARTIFACT: &str = "windows-portable-v1.json";
const MAX_BYTES: u64 = 1024 * 1024;

fn pinned(var: &str, tool: &str) -> PathBuf {
    let path = PathBuf::from(std::env::var_os(var).unwrap_or_else(|| panic!("Supply {var}")));
    assert!(path.is_absolute());
    let pin = PINS
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(" = ")?;
            let name = key.trim_matches('"').rsplit('/').next()?;
            (name == tool).then(|| value.trim_matches('"'))
        })
        .unwrap();
    let mut command = Command::new(&path);
    command.env_clear();
    #[cfg(windows)]
    command.env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
    let output = command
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

fn stage_latest(f: &Fixture) {
    f.writer.execute_batch(
        r#"ROLLBACK; UPDATE session_message SET data='{"text":"hello","native":"excluded","credentialID":"excluded","generation":2}';
           BEGIN; INSERT INTO session_message VALUES('foreign','s',2,'user',2,2,'{"text":"excluded"}');"#,
    ).unwrap();
    assert_eq!(
        f.stage("stage"),
        json!({"messages":1,"claude":1,"codex":2,"histories":0,"unavailable":0,"unmapped":0})
    );
}

fn verified_files(root: &Path, expected: &[PathBuf]) -> Vec<Vec<u8>> {
    let mut files = Vec::new();
    inventory(root, root, &mut files);
    files.sort();
    assert_eq!(files, expected);
    expected
        .iter()
        .map(|path| fs::read(root.join(path)).unwrap())
        .collect()
}

fn backup_and_restore(f: &Fixture) -> Vec<PathBuf> {
    let root = f.dir.path();
    let restic = pinned("DOTFILES_TEST_RESTIC", "restic");
    let repo = Repository::init(root, restic);
    let expected = sources(f);
    let report =
        json!({"messages":1,"claude":1,"codex":2,"histories":0,"unavailable":0,"unmapped":0});
    assert_eq!(f.stage("previous"), report);
    let previous = root.join("previous");
    let original = verified_files(&previous, &expected);
    let first = repo.backup(&previous);
    stage_latest(f);
    let staged = verified_files(&root.join("stage"), &expected);
    let latest = repo.backup(&root.join("stage"));
    assert_ne!(first, latest);
    let home = root.join("restored");
    repo.restore(&latest, &home);
    assert!(
        verified_files(&home, &expected) == staged,
        "Latest restore differs"
    );
    let generation: i64 = restored(&home, DB)
        .query_row(
            "SELECT json_extract(data,'$.generation') FROM session_message WHERE id='m'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(generation, 2);
    write(
        &f.home.join(format!(".claude/projects/p/{CLAUDE_ID}.jsonl")),
        b"{",
    );
    rejected(
        f.cmd("incomplete").output().unwrap(),
        "Incomplete transcript",
    );
    let snapshots: Value = serde_json::from_str(&repo.run(
        root,
        &["snapshots", "--json", "--tag", "transcript-sources"],
    ))
    .unwrap();
    let ids: BTreeSet<_> = snapshots
        .as_array()
        .unwrap()
        .iter()
        .map(|snapshot| snapshot["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, BTreeSet::from([first.as_str(), latest.as_str()]));
    let prior = root.join("prior-restore");
    repo.restore(&first, &prior);
    assert!(
        verified_files(&previous, &expected) == original,
        "First stage changed"
    );
    assert!(
        verified_files(&prior, &expected) == original,
        "First restore differs"
    );
    expected
}

fn verify_recall(root: &Path, home: &Path) {
    let recall = pinned("DOTFILES_TEST_RECALL", "recall");
    let run = |index: &str, args: &[&str]| {
        let output = Command::new(&recall)
            .env_clear()
            .current_dir(home)
            .env("HOME", home)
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
        assert!(Path::new(source["root"].as_str().unwrap()).starts_with(home));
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
}

// The handoff carries four synthetic files in fixed order, never executable
// paths, archive members, a source home, or a restic repository.
fn publish(f: &Fixture, path: &Path) {
    let expected = backup_and_restore(f);
    let files = verified_files(&f.dir.path().join("restored"), &expected);
    let payload = serde_json::to_vec(&files.iter().map(hex::encode).collect::<Vec<_>>()).unwrap();
    assert!(payload.len() as u64 <= MAX_BYTES);
    fs::File::create_new(path)
        .unwrap()
        .write_all(&payload)
        .unwrap();
}

fn receive(f: &Fixture, path: &Path) -> Result<PathBuf, &'static str> {
    if !path.symlink_metadata().unwrap().is_file() {
        return Err("Expected a regular synthetic artifact");
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .unwrap()
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .unwrap();
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Oversized synthetic artifact");
    }
    let input: Vec<String> = serde_json::from_slice(&bytes).map_err(|_| "Invalid artifact")?;
    let paths = sources(f);
    stage_latest(f);
    let expected = verified_files(&f.dir.path().join("stage"), &paths);
    if input.len() != expected.len() {
        return Err("Wrong synthetic file count");
    }
    // Compare with an independent local stage before opening any received
    // SQLite database or letting Recall read the handoff.
    let mut files = Vec::new();
    for (encoded, original) in input.iter().zip(expected) {
        let file = hex::decode(encoded).map_err(|_| "Malformed file")?;
        if file != original {
            return Err("Unexpected synthetic file bytes");
        }
        files.push(file);
    }
    let home = f.dir.path().join("received");
    fs::create_dir(&home).unwrap();
    for (relative, contents) in paths.iter().zip(files) {
        write(&home.join(relative), &contents);
    }
    Ok(home)
}

#[test]
fn foreign_and_incomplete_handoffs_never_reach_recall() {
    for (payload, reason) in [
        (b"[]".to_vec(), "Wrong synthetic file count"),
        (
            br#"["00","00","00","00"]"#.to_vec(),
            "Unexpected synthetic file bytes",
        ),
        (br#"{"path":"../other"}"#.to_vec(), "Invalid artifact"),
        (
            vec![0; MAX_BYTES as usize + 1],
            "Oversized synthetic artifact",
        ),
    ] {
        let f = Fixture::new();
        let path = f.dir.path().join(ARTIFACT);
        write(&path, &payload);
        assert_eq!(receive(&f, &path).unwrap_err(), reason);
        assert!(!f.dir.path().join("received").exists());
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires pinned Recall and restic in an isolated Linux account"]
fn encrypted_restore_survives_recall_index_export_and_restore() {
    let producer = Fixture::new();
    let path = producer.dir.path().join(ARTIFACT);
    publish(&producer, &path);
    let consumer = Fixture::new();
    let home = receive(&consumer, &path).unwrap();
    verify_recall(consumer.dir.path(), &home);
}

#[test]
#[ignore = "two separate GitHub-hosted jobs with a synthetic artifact"]
fn hosted_portable() {
    use std::env;
    assert_eq!(env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(
        env::var("DOTFILES_RUNNER_ENVIRONMENT").as_deref(),
        Ok("github-hosted")
    );
    let os = if cfg!(windows) { "Windows" } else { "Linux" };
    assert!(
        env::var("RUNNER_OS").as_deref() == Ok(os)
            && !cfg!(debug_assertions)
            && (!cfg!(windows) || cfg!(target_env = "msvc")),
        "Expected native release build"
    );
    let arch = match env::consts::ARCH {
        "x86_64" => "X64",
        "aarch64" => "ARM64",
        _ => panic!("Unsupported runner architecture"),
    };
    assert_eq!(env::var("RUNNER_ARCH").as_deref(), Ok(arch));
    let temp = PathBuf::from(env::var_os("RUNNER_TEMP").unwrap());
    assert!(temp.is_absolute());
    let path = temp.join(ARTIFACT);
    let f = Fixture::in_dir(tempfile::tempdir_in(&temp).unwrap());
    if cfg!(windows) {
        assert!(!path.try_exists().unwrap(), "Expected a fresh artifact");
        publish(&f, &path);
    } else {
        let home = receive(&f, &path).unwrap();
        verify_recall(f.dir.path(), &home);
    }
}
