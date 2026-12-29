//! Opt-in, disposable lab. See verify/lab/README.md for the pinned tools.
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use std::os::unix::process::ExitStatusExt;
use std::{
    env, fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

#[path = "../../../verify/lab/cached.rs"]
mod cached_native;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const CANDIDATE: &str = env!("CARGO_BIN_EXE_dotfiles");
const EXCLUDED: &str = "excluded-fixture-marker";
const HISTORY: &str = "thread_history_1.sqlite";
const PROJECTS: &str = "thread_projects.sqlite";

fn link_tool(bin: &Path, tool: &str) -> Result<()> {
    let path = env::split_paths(&env::var_os("PATH").unwrap())
        .map(|dir| dir.join(tool))
        .find(|p| p.is_absolute() && p.is_file())
        .ok_or_else(|| format!("missing {tool} on PATH"))?;
    symlink(path.canonicalize()?, bin.join(tool))?;
    Ok(())
}

fn script(path: &Path, body: &str) -> Result<()> {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn run(cmd: &mut Command, code: i32) -> Result<String> {
    let output = cmd.output()?;
    let text = String::from_utf8([output.stdout, output.stderr].concat())?;
    assert!(!text.contains(EXCLUDED), "excluded data in command output");
    assert_eq!(
        output
            .status
            .code()
            .or_else(|| output.status.signal().map(|sig| 128 + sig)),
        Some(code),
        "{cmd:?}: {text}"
    );
    Ok(text)
}

#[derive(Deserialize, Debug, PartialEq, Eq)]
struct Snapshot {
    id: String,
    tags: Vec<String>,
    paths: Vec<PathBuf>,
}

struct Lab {
    home: PathBuf,
    state: PathBuf,
    checkout: PathBuf,
}

impl Lab {
    fn command(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.current_dir(&self.home)
            .env_clear()
            .env("HOME", &self.home)
            .env("TMPDIR", &self.home)
            .env("PATH", format!("{}/bin:/usr/bin:/bin", self.home.display()))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "file");
        cmd
    }

    fn prepare(home: PathBuf) -> Result<Self> {
        let lab = Self {
            state: home.join(".local/state/dotfiles/transcripts"),
            checkout: home.join("checkout"),
            home,
        };
        let home = &lab.home;
        let bin = home.join("bin");
        fs::create_dir(&bin)?;
        link_tool(&bin, "restic")?;
        link_tool(&bin, "recall")?;
        symlink(CANDIDATE, bin.join("candidate"))?;
        script(&bin.join("mise"), r#"test "$*" = "trust $PWD/mise.toml""#)?;
        // Only this shim selects a repository. Never inherit vault or backend settings.
        script(
            &bin.join("fnox"),
            r#"
test "$1 $2 $3 $4 $5" = "-c $HOME/.config/fnox/transcripts.toml exec -- restic"
shift 5
if test "$1" = backup; then
    test "$2" = --tag
    if test "$3" = codex-history && test -f "$HOME/interrupt"; then
        test "$PPID" = "$(cat "$HOME/worker")"
        kill -KILL "$PPID"
        exit 1
    fi
    if test "$3" = transcripts && test -f "$HOME/offline"; then exit 23; fi
fi
exec restic -r "$HOME/repository" --password-file "$HOME/disposable" "$@""#,
        )?;
        fs::write(home.join("disposable"), EXCLUDED)?;
        fs::create_dir_all(home.join(".config/fnox"))?;
        fs::write(home.join(".config/fnox/transcripts.toml"), "")?;
        fs::create_dir_all(home.join(".config/dotfiles"))?;
        fs::write(home.join(".config/dotfiles/profile"), "base\n")?;
        fs::create_dir_all(&lab.state)?;
        fs::write(lab.state.join("codex-history"), "")?;
        run(lab.restic().arg("init"), 0)?;
        Ok(lab)
    }

    fn restic(&self) -> Command {
        let mut cmd = self.command("restic");
        cmd.arg("-r")
            .arg(self.home.join("repository"))
            .arg("--password-file")
            .arg(self.home.join("disposable"));
        cmd
    }

    fn snapshots(&self) -> Result<Vec<Snapshot>> {
        let mut snapshots: Vec<Snapshot> =
            serde_json::from_str(&run(self.restic().args(["snapshots", "--json"]), 0)?)?;
        snapshots.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(snapshots)
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        run(
            self.command("git")
                .current_dir(self.home.join("origin"))
                .args([
                    "-c",
                    "user.name=Lab",
                    "-c",
                    "user.email=test@example.org",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .args(args),
            0,
        )
    }

    fn handoff(&self) -> Result<()> {
        let origin = self.home.join("origin");
        fs::create_dir(&origin)?;
        let git = |args: &[&str]| self.git(args);
        git(&["init", "-b", "main"])?;
        let launcher = origin.join("dotfiles");
        script(&launcher, "exit 99")?;
        git(&["add", "."])?;
        git(&["commit", "-m", "old launcher"])?;
        git(&["clone", ".", "../checkout"])?;
        // Topgrade runs the transcript commands separately after convergence.
        script(
            &launcher,
            r#"
if test "$1" = maintain; then
    if test -f "$HOME/offline"; then exit 23; fi
    exit 0
fi
echo "$$" > "$HOME/worker"
exec candidate "$@""#,
        )?;
        fs::write(origin.join("mise.toml"), "")?;
        git(&["add", "."])?;
        git(&["commit", "-m", "new launcher"])?;
        git(&["branch", "verified"])?;
        fs::write(self.home.join("offline"), "")?;
        run(
            self.command("candidate")
                .current_dir(&self.checkout)
                .arg("converge"),
            23,
        )?;
        assert_eq!(
            fs::read(self.checkout.join("dotfiles"))?,
            fs::read(launcher)?
        );
        Ok(())
    }

    fn job(&self, args: &[&str], code: i32) -> Result<String> {
        run(
            self.command("./dotfiles")
                .current_dir(&self.checkout)
                .arg("transcripts")
                .args(args),
            code,
        )
    }

    fn restore(&self, snapshot: &Snapshot, expected: &[PathBuf]) -> Result<PathBuf> {
        // Older snapshots name the directory. A filtered backup may name the exports.
        let individual_exports = snapshot.tags == ["transcripts"] && snapshot.paths != expected;
        if !individual_exports {
            assert_eq!(snapshot.paths, expected);
        }
        let target = self.home.join(&snapshot.id);
        fs::create_dir(&target)?;
        run(
            self.restic()
                .args(["restore", &snapshot.id, "--verify", "--target"])
                .arg(&target),
            0,
        )?;
        let mut files = Vec::new();
        collect(&target, &mut files)?;
        let mut files: Vec<_> = files
            .iter()
            .map(|p| Path::new("/").join(p.strip_prefix(&target).unwrap()))
            .collect();
        files.sort();
        if snapshot.tags == ["transcripts"] {
            assert!(files.iter().all(|p| p.parent() == Some(&expected[0])));
            if individual_exports {
                let mut paths = snapshot.paths.clone();
                paths.sort();
                assert_eq!(paths, files);
            }
        } else {
            assert_eq!(files, expected);
        }
        Ok(target.join(self.state.strip_prefix("/")?))
    }
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            collect(&entry.path(), files)?;
        } else {
            assert!(entry.file_type()?.is_file(), "unexpected link in restore");
            let bytes = fs::read(entry.path())?;
            assert!(
                !bytes
                    .windows(EXCLUDED.len())
                    .any(|w| w == EXCLUDED.as_bytes()),
                "excluded data in restore"
            );
            files.push(entry.path());
        }
    }
    Ok(())
}

fn verify_history(dir: &Path, rows: &[&str]) -> Result<()> {
    let open = |name| Connection::open_with_flags(dir.join(name), OpenFlags::SQLITE_OPEN_READ_ONLY);
    let db = open(HISTORY)?;
    let projects = open(PROJECTS)?;
    for input in [&db, &projects] {
        assert_eq!(
            input.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))?,
            "ok"
        );
    }
    let messages = db
        .prepare("SELECT message FROM thread_items WHERE thread_id='one' ORDER BY rowid")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(messages, rows);
    let mappings = projects
        .prepare("SELECT id || ':' || cwd || ':' || source FROM threads")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(mappings, ["one:/example:cli"]);
    Ok(())
}

fn seed(lab: &Lab) -> Result<(Connection, PathBuf)> {
    let codex = lab.home.join(".codex");
    let sessions = codex.join("sessions/2026/01/01");
    fs::create_dir_all(&sessions)?;
    let rollout =
        sessions.join("rollout-2026-01-01T00-00-00-00000000-0000-4000-8000-000000000001.jsonl");
    let first = r#"{"timestamp":"2026-01-01T00:00:00Z","type":"session_meta","payload":{"id":"00000000-0000-4000-8000-000000000001","timestamp":"2026-01-01T00:00:00Z","cwd":"/example"}}
{"timestamp":"2026-01-01T00:00:01Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"first prompt"}]}}
"#;
    fs::write(&rollout, first)?;
    fs::write(codex.join("auth.json"), EXCLUDED)?;
    symlink(
        codex.join("auth.json"),
        codex.join("thread_history_2.sqlite"),
    )?;
    Connection::open(codex.join("state_1.sqlite"))?.execute_batch(&format!(
        "CREATE TABLE threads(id TEXT, cwd TEXT, source TEXT, private TEXT);
         INSERT INTO threads VALUES ('one','/example','cli','{EXCLUDED}'),('other','/{EXCLUDED}','exec','');"))?;
    // Hold the source open: a plain copy of the main file would miss WAL rows.
    let db = Connection::open(codex.join(HISTORY))?;
    db.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
        CREATE TABLE thread_items(thread_id TEXT, message TEXT);
        INSERT INTO thread_items VALUES ('one','before');",
    )?;
    Ok((db, rollout))
}

fn append_reply(rollout: &Path) -> Result<()> {
    let first = fs::read_to_string(rollout)?;
    fs::write(
        rollout,
        format!(
            "{first}{}\n",
            r#"{"timestamp":"2026-01-01T00:00:02Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"second reply"}]}}"#
        ),
    )?;
    Ok(())
}

#[test]
#[ignore = "requires disposable non-root runner with pinned Restic and Recall"]
fn restore_before_and_after_interrupted_update() -> Result<()> {
    assert!(!rustix::process::getuid().is_root());
    let tmp = tempfile::tempdir()?;
    let lab = Lab::prepare(tmp.path().canonicalize()?)?;
    let (db, rollout) = seed(&lab)?;
    let codex = lab.home.join(".codex");
    let staging = lab.state.join("history-staging");
    let archives = lab.state.join("recall");
    let enabled = lab.state.join("enabled");
    let receipt = lab.state.join("history-uploaded");
    let history = ["--history", "--scheduled"];
    let archive = ["--scheduled"];
    let schedule = || -> Result<()> {
        for args in [&history[..], &archive[..]] {
            run(lab.command("candidate").arg("transcripts").args(args), 0)?;
        }
        Ok(())
    };
    schedule()?;
    assert!(!archives.exists() && !staging.exists());
    fs::write(&enabled, "")?;
    schedule()?;
    let previous = lab.snapshots()?;
    assert_eq!(previous.len(), 2);
    let old = archives.join("recall-000001.jsonl");
    let original = fs::read(&old)?;
    for path in [&old, &receipt] {
        fs::File::open(path)?.set_modified(SystemTime::UNIX_EPOCH)?;
    }
    fs::write(staging.join("unrelated"), EXCLUDED)?;
    append_reply(&rollout)?;
    db.execute_batch("INSERT INTO thread_items VALUES ('one','interrupted');")?;
    lab.handoff()?;
    fs::write(lab.home.join("interrupt"), "")?;
    lab.job(&history, 137)?;
    let interrupted = fs::read(staging.join(HISTORY))?;
    let mapping = fs::read(staging.join(PROJECTS))?;
    assert_eq!(receipt.metadata()?.modified()?, SystemTime::UNIX_EPOCH);
    assert!(lab.job(&archive, 1)?.contains("fnox failed"));
    assert!(
        lab.job(&["--health"], 1)?
            .contains("latest archive not backed up")
    );
    assert_eq!(lab.snapshots()?, previous);
    fs::remove_file(lab.home.join("interrupt"))?;
    fs::remove_file(lab.home.join("offline"))?;
    db.execute_batch("INSERT INTO thread_items VALUES ('one','after');")?;
    assert!(
        run(
            lab.command("candidate")
                .current_dir(&lab.checkout)
                .arg("converge"),
            0
        )?
        .contains("converged")
    );
    assert!(
        lab.job(&history, 0)?
            .contains("History staging recovery directory")
    );
    let recovery = fs::read_dir(&lab.state)?
        .filter_map(|e| e.ok())
        .find(|e| {
            e.file_name()
                .as_encoded_bytes()
                .starts_with(b"history-recovery-")
        })
        .unwrap()
        .path();
    assert_eq!(recovery.metadata()?.permissions().mode() & 0o777, 0o700);
    assert_eq!(fs::read(recovery.join(HISTORY))?, interrupted);
    assert_eq!(fs::read(recovery.join(PROJECTS))?, mapping);
    assert!(!staging.join(HISTORY).exists() && !staging.join(PROJECTS).exists());
    assert_eq!(fs::read_to_string(staging.join("unrelated"))?, EXCLUDED);
    assert!(lab.job(&archive, 0)?.contains("Uploaded"));
    let current = lab.snapshots()?;
    assert_eq!(current.len(), 4);
    assert!(previous.iter().all(|s| current.contains(s)));
    let health = lab.job(&["--health"], 0)?;
    for tag in ["codex-history", "transcripts"] {
        assert!(health.contains(&format!("{tag}: 2 snapshots")));
    }
    lab.job(&history, 0)?;
    lab.job(&archive, 0)?;
    assert_eq!(lab.snapshots()?, current);
    // Recovery must work without access to the original databases or local exports.
    drop(db);
    fs::rename(&codex, lab.home.join("away-codex"))?;
    fs::rename(&lab.state, lab.home.join("away-transcripts"))?;
    run(lab.restic().args(["check", "--read-data"]), 0)?;
    for snapshot in current {
        let prior = previous.contains(&snapshot);
        if snapshot.tags == ["codex-history"] {
            let dir = lab.restore(&snapshot, &[staging.join(HISTORY), staging.join(PROJECTS)])?;
            let rows: &[&str] = if prior {
                &["before"]
            } else {
                &["before", "interrupted", "after"]
            };
            verify_history(&dir.join("history-staging"), rows)?;
        } else {
            assert_eq!(snapshot.tags, ["transcripts"]);
            let dir = lab
                .restore(&snapshot, std::slice::from_ref(&archives))?
                .join("recall");
            let mut exports = fs::read_dir(&dir)?
                .map(|e| e.map(|f| f.path()))
                .collect::<std::io::Result<Vec<_>>>()?;
            exports.sort();
            // Legacy whole-directory snapshots also carried Recall's writer lock.
            if exports.first() == Some(&dir.join(".lock")) {
                exports.remove(0);
            }
            let mut expected = vec![dir.join("recall-000001.jsonl")];
            if !prior {
                expected.push(dir.join("recall-000002.jsonl"));
            }
            assert_eq!(exports, expected);
            assert_eq!(fs::read(&exports[0])?, original);
            let latest = exports.last().unwrap();
            let contents = fs::read_to_string(latest)?;
            assert!(contents.contains("first prompt"));
            assert_eq!(contents.contains("second reply"), !prior);
            run(lab.command("recall").arg("verify").arg(latest), 0)?;
            run(
                lab.command("recall")
                    .arg("restore")
                    .arg(latest)
                    .arg("--to")
                    .arg(dir.parent().unwrap().join("new-index")),
                0,
            )?;
        }
    }
    Ok(())
}

#[test]
#[ignore = "opt-in Recall upload exclusion regression; requires pinned Restic and Recall"]
fn scheduled_archive_restores_only_recall_exports() -> Result<()> {
    assert!(!rustix::process::getuid().is_root());
    let tmp = tempfile::tempdir()?;
    let lab = Lab::prepare(tmp.path().canonicalize()?)?;
    let (_db, _rollout) = seed(&lab)?;
    let archives = lab.state.join("recall");
    fs::create_dir(&archives)?;
    fs::write(lab.state.join("enabled"), "")?;
    fs::remove_file(lab.state.join("codex-history"))?;
    let stray = archives.join("unrelated.txt");
    fs::write(&stray, EXCLUDED)?;
    run(
        lab.command("candidate")
            .args(["transcripts", "--scheduled"]),
        0,
    )?;
    assert_eq!(fs::read_to_string(stray)?, EXCLUDED);
    let snapshots = lab.snapshots()?;
    assert_eq!(snapshots.len(), 1);
    let snapshot = &snapshots[0];
    assert_eq!(snapshot.tags, ["transcripts"]);
    let export = archives.join("recall-000001.jsonl");
    let restored = lab
        .restore(snapshot, std::slice::from_ref(&archives))?
        .join("recall");
    let restored_export = restored.join(export.file_name().unwrap());
    assert_eq!(fs::read(&restored_export)?, fs::read(export)?);
    assert_eq!(
        fs::read_dir(&restored)?.count(),
        1,
        "only the export may be restored"
    );
    run(lab.command("recall").arg("verify").arg(restored_export), 0)?;
    run(
        lab.command("candidate").args(["transcripts", "--health"]),
        0,
    )?;
    Ok(())
}
