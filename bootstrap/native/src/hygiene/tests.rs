use super::*;
mod worktrees;
use std::{
    env,
    os::unix::fs::{PermissionsExt, symlink},
    time::SystemTime,
};

fn script(home: &Path, name: &str, body: &str) {
    let path = home.join("bin").join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    fs::create_dir(home.join("bin")).unwrap();
    script(
        home,
        "df",
        "printf 'disk blocks used\\nvol 2000000 1048576\\n'",
    );
    script(home, "lsof", "printf 'p1\\0ncwd\\0n/idle\\0\\n'");
    for name in ["git", "find"] {
        symlink(format!("/usr/bin/{name}"), home.join("bin").join(name)).unwrap();
    }
    dir
}

fn isolated(home: &Path, case: &str) -> Command {
    let home = home.canonicalize().unwrap();
    let mut child = Command::new(env::current_exe().unwrap());
    child
        .env_clear()
        .env("HOME", &home)
        .env("PATH", home.join("bin"))
        .env("HYGIENE_CASE", case)
        .current_dir(home)
        .args(["--exact", "hygiene::tests::sandbox", "--nocapture"]);
    child
}

fn check(case: &str) {
    let dir = fixture();
    let output = isolated(dir.path(), case).output().unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}

#[test]
fn sandbox() {
    let Ok(case) = env::var("HYGIENE_CASE") else {
        return;
    };
    let home = env::current_dir().unwrap();
    assert_eq!(
        home,
        PathBuf::from(env::var_os("HOME").unwrap())
            .canonicalize()
            .unwrap()
    );
    assert_eq!(
        env::split_paths(&env::var_os("PATH").unwrap()).collect::<Vec<_>>(),
        vec![home.join("bin")]
    );
    let runner = Runner {
        home: &home,
        signal: Arc::default(),
    };
    match case.as_str() {
        "receipts" => receipts(&runner),
        "cache" => caches(&runner),
        "retention" => retention(&runner),
        "tools" => tools(&runner),
        "installs" => installs(&runner),
        "builds" => builds(&runner),
        "alias" => aliased_home(&runner),
        "git" => repositories(&runner),
        "squash" => squash(&runner),
        "guards" => worktrees::guards(&runner),
        "activity" => worktrees::activity(&runner),
        "remote" => worktrees::remote(&runner),
        "detached" => worktrees::detached(&runner),
        "landed" => worktrees::landed(&runner),
        "report" => worktrees::report(&runner),
        "report-alias" => worktrees::report_alias(&runner),
        "report-history" => worktrees::report_history(&runner),
        "report-errors" => worktrees::report_errors(&runner),
        "signal" => {
            run(&home, &["--dry-run".into()]).unwrap();
        }
        _ => panic!("unknown fixture"),
    }
}

#[test]
fn log_cap_keeps_lines_inode_and_concurrent_appends() -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let tmp = tempfile::tempdir()?;
    let log = tmp.path().join("worker.log");
    let content = "line of output\n".repeat(CAP as usize / 10);
    for concurrent in ["", "concurrent append\n"] {
        fs::write(&log, &content)?;
        let mut writer = append(&log)?;
        let before = writer.metadata()?.ino();
        let result = cap(&log, || writer.write_all(concurrent.as_bytes()).unwrap())?.unwrap();
        let after = log.metadata()?;
        assert_eq!(after.ino(), before);
        assert!(after.len() <= CAP + concurrent.len() as u64);
        assert_eq!(
            result,
            format!("capped from {} to {} bytes", content.len(), after.len())
        );
        let actual = fs::read_to_string(&log)?;
        let tail = actual.strip_prefix(concurrent).unwrap();
        assert!(tail.starts_with("line of output\n") && content.ends_with(tail));
        writeln!(writer, "after cap")?;
        assert_eq!(fs::read_to_string(&log)?, format!("{actual}after cap\n"));
    }
    Ok(())
}

#[test]
fn state_recovers_only_from_missing_or_undecodable_records() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("state");
    for invalid in [None, Some("{"), Some(r#"{"wrong":"shape"}"#)] {
        if let Some(text) = invalid {
            fs::write(&path, text)?;
        }
        let state = read_state(&path, true)?;
        assert_eq!((state.last_run, state.last_cache), (0, 0));
        assert!(state.candidates.is_empty());
    }
    let valid = serde_json::json!({"lastRun":5,"lastCache":6,"candidates":{"key":{"head":"a".repeat(40),"since":7}}});
    fs::write(&path, valid.to_string())?;
    assert_eq!(serde_json::to_value(read_state(&path, true)?)?, valid);
    assert!(read_state(tmp.path(), true).is_err());
    if !getuid().is_root() {
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000))?;
        assert_eq!(
            read_state(&path, true).err().unwrap().kind(),
            ErrorKind::PermissionDenied
        );
    }
    Ok(())
}

#[test]
fn scheduled_receipts_and_retry() {
    check("receipts");
}
#[test]
fn cache_age_exclusions_and_timeout() {
    check("cache");
}
#[test]
fn retention_uses_only_the_selected_root_and_whole_days() {
    for setting in ["", "relative", "custom"] {
        let tmp = fixture();
        let mut cmd = isolated(tmp.path(), "retention");
        if setting == "custom" {
            cmd.env(
                "CODEX_HOME",
                tmp.path().canonicalize().unwrap().join("custom"),
            );
        } else {
            cmd.env("CODEX_HOME", setting);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn only_idle_tagged_ignored_build_roots_are_removed() {
    check("builds");
}

fn builds(runner: &Runner) {
    let h = runner.home;
    let mut kept = vec![];
    for (repo, name, days) in [
        (".claude/worktrees/owner/review", "target", 10),
        ("projects/org/active", "target", 1),
        ("projects/org/python", ".venv", 10),
        ("projects/org/nested", "nested/target", 10),
        ("projects/org/untagged", "target", 10),
        ("projects/org/tracked", "target", 10),
    ] {
        let root = h.join(repo);
        fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-b", "main"]);
        if !repo.ends_with("/tracked") {
            fs::write(root.join(".gitignore"), "target/\n.venv/\n").unwrap();
        }
        let dir = root.join(name);
        let artifact = dir.join("output");
        aged(&artifact, days);
        if !repo.ends_with("/untagged") {
            let tag = dir.join("CACHEDIR.TAG");
            fs::write(&tag, "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
            age(&tag);
        }
        age(&dir);
        if !repo.ends_with("/review") {
            kept.push(artifact);
        }
    }
    let review = h.join(".claude/worktrees/owner/review");
    for apply in [false, true] {
        let (text, errors) = cache::cleanup(runner, apply, Duration::from_secs(10)).unwrap();
        assert!(errors.is_empty(), "{text}");
        assert!(text.contains("idle for 3 days:") && text.contains("review/target\n"));
        assert_eq!(review.join("target").exists(), !apply);
        assert!(review.join(".gitignore").exists());
        for file in &kept {
            assert!(file.exists(), "{}", file.display());
        }
    }
}

#[test]
fn optional_tools_aggregate_failures_and_share_one_deadline() {
    check("tools");
}

#[test]
fn remote_install_cleanup_protects_unknown_processes_and_links() {
    check("installs");
}

fn aged(path: &Path, days: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "fixture").unwrap();
    File::open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(days * 86400 + 43200))
        .unwrap();
}

fn retention(runner: &Runner) {
    let home = runner.home;
    let default = home.join(".codex");
    let custom = home.join("custom");
    let (root, untouched) = if env::var_os("CODEX_HOME").unwrap() == custom.as_os_str() {
        (&custom, &default)
    } else {
        (&default, &custom)
    };
    let mut removed = vec![];
    let mut kept = vec![];
    for other in [untouched.as_path(), home, &home.join("relative")] {
        kept.push(other.join("visualizations/other"));
    }
    let old = root.join("visualizations/old/nested");
    aged(&old, 31);
    removed.push(old);
    for name in [
        ".tmp/marketplaces/sample/plugin.json",
        ".tmp/plugins.lock",
        "archived_sessions/rollout.jsonl",
        "archived_sessions/nested/rollout.jsonl.zst",
        "sessions/rollout.jsonl",
        "sessions/2026/01/01/rollout.jsonl.zst",
        "config.toml",
        "history.jsonl",
        "session_index.jsonl",
        "thread_history_1.sqlite",
        "memories/note.md",
        "skills/custom/SKILL.md",
    ] {
        kept.push(root.join(name));
    }
    for name in [
        "Library/Developer/Xcode/Archives/release",
        "Library/Developer/CoreSimulator/Devices/runtime",
        "projects/repo/source",
    ] {
        kept.push(home.join(name));
    }
    for path in &kept {
        aged(path, 400);
    }
    for (dir, days) in [
        ("Library/Developer/Xcode/DerivedData", 30),
        ("Library/Logs/CoreSimulator", 14),
    ] {
        let path = home.join(dir);
        aged(&path.join("warm"), days);
        aged(&path.join("old"), days + 1);
        removed.push(path.join("old"));
        kept.push(path.join("warm"));
    }
    let warm = root.join("visualizations/warm");
    aged(&warm, 30);
    kept.push(warm);
    for apply in [false, true] {
        let (text, errors) = cache::cleanup(runner, apply, Duration::from_secs(10)).unwrap();
        assert!(errors.is_empty(), "{text}");
        for path in &kept {
            assert!(path.exists(), "lost {}", path.display());
        }
        for path in &removed {
            assert_eq!(path.exists(), !apply, "{}", path.display());
        }
    }
    assert!(!root.join("visualizations/old").exists());
    fs::remove_file(root.join("visualizations/warm")).unwrap();
    aged(&root.join("visualizations/old/only"), 100);
    cache::cleanup(runner, true, Duration::from_secs(10)).unwrap();
    assert!(root.join("visualizations").is_dir());
    assert!(!root.join("visualizations/old").exists());
}

fn tools(runner: &Runner) {
    let h = runner.home;
    let calls = h.join("calls");
    let log = |name: &str, body: &str| {
        script(
            h,
            name,
            &format!("test \"$PWD\" = \"$HOME\" || exit 91\necho \"{name} $*\" >> calls\n{body}"),
        )
    };
    log("df", "printf 'header\\nvol 2000000 1048576\\n'");
    log("mise", "echo 2026.10.9");
    for name in ["xcrun", "pnpm", "docker"] {
        log(name, "exit 0");
    }
    let run = |apply| cache::cleanup(runner, apply, Duration::from_secs(10)).unwrap();
    let read = || fs::read_to_string(&calls).unwrap();
    assert!(run(false).1.is_empty());
    assert!(!read().contains("prune") && !read().contains("delete"));
    assert!(run(true).1.is_empty());
    for action in [
        "xcrun simctl delete unavailable",
        "pnpm store prune",
        "mise prune --yes",
    ] {
        assert!(read().lines().any(|s| s == action));
    }
    assert!(!read().contains("docker "));
    fs::remove_file(h.join("bin/mise")).unwrap();
    fs::remove_file(h.join("bin/pnpm")).unwrap();
    log("xcrun", "exit 1");
    fs::remove_file(&calls).unwrap();
    assert!(run(true).1.is_empty());
    assert!(!read().contains("prune") && !read().contains("delete"));
    log("mise", "echo 2026.10.9");
    fs::create_dir_all(h.join(".gradle/daemon")).unwrap();
    fs::remove_file(h.join("bin/find")).unwrap();
    for (name, spawn) in [("find", true), ("find", false), ("pnpm", false)] {
        if name == "pnpm" {
            log("find", "exit 0");
        }
        if !spawn {
            log(name, "echo fixture-error >&2; exit 1");
        }
        fs::remove_file(&calls).unwrap();
        let (text, errors) = run(true);
        assert!(!errors.is_empty());
        for e in errors {
            assert!(e.starts_with(name) && e.ends_with("exited 1"), "{e}");
            let detail = if spawn {
                "could not run:"
            } else {
                "fixture-error"
            };
            assert!(text.contains(&format!("warning: {e}: {detail}")), "{text}");
        }
        assert_eq!(read().matches("df ").count(), 2);
        assert!(read().contains("mise prune --yes") && text.contains("done used="));
        assert!(!read().contains("docker "));
    }
    log("find", "trap ': > cancelled; exit 0' TERM\n/bin/sleep 5");
    fs::remove_file(&calls).unwrap();
    let (text, errors) = cache::cleanup(runner, true, Duration::from_millis(500)).unwrap();
    assert_eq!(errors, ["timed out after 500ms"], "{text}");
    assert!(h.join("cancelled").exists());
    assert_eq!(read().lines().count(), 2);
    assert!(read().lines().last().unwrap().starts_with("find "));
}

fn installs(runner: &Runner) {
    let h = runner.home;
    let remote = h.join(".claude/remote");
    let srv = remote.join("srv");
    aged(&srv.join("old/server"), 20);
    age(&srv.join("old"));
    aged(&srv.join("new/server"), 1);
    let cli = remote.join("ccd-cli");
    aged(&cli.join("old"), 20);
    aged(&cli.join("new"), 1);
    aged(&cli.join("2.1 (running)"), 10);
    script(h, "pgrep", "exit 2");
    let run = |apply| cache::cleanup(runner, apply, Duration::from_secs(10)).unwrap();
    assert!(!run(true).1.is_empty());
    assert!(srv.join("old").exists() && cli.join("old").exists());
    script(
        h,
        "pgrep",
        r#"case "$2" in *'2\.1 \(running\)') exit 0;; *) exit 1;; esac"#,
    );
    assert!(run(false).1.is_empty());
    assert!(srv.join("old").exists() && cli.join("old").exists());
    assert!(run(true).1.is_empty());
    assert!(!srv.join("old").exists() && !cli.join("old").exists());
    assert!(
        srv.join("new").exists() && cli.join("new").exists() && cli.join("2.1 (running)").exists()
    );
    let outside = h.join("outside");
    fs::rename(&remote, &outside).unwrap();
    symlink(&outside, &remote).unwrap();
    aged(&cli.join("old"), 20);
    assert!(run(true).1.is_empty());
    assert!(outside.join("ccd-cli/old").exists());
}
#[test]
fn build_cleanup_accepts_home_aliases_but_rejects_links_below_home() {
    check("alias");
}
#[test]
fn merged_work_and_activity() {
    check("git");
}

#[test]
fn squash_requires_the_exact_patch_and_records_the_removed_head() {
    check("squash");
}

fn squash(runner: &Runner) {
    let home = runner.home;
    let repo = home.join("projects/package:with space");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["commit", "--allow-empty", "-m", "base"]);
    git(&repo, &["checkout", "-b", "feature"]);
    let commit = |content: &str| {
        fs::write(repo.join("feature"), content).unwrap();
        git(&repo, &["add", "feature"]);
        git(&repo, &["commit", "-m", "step"]);
    };
    commit("one\n");
    commit("one\ntwo\n");
    let head = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["checkout", "main"]);
    git(&repo, &["remote", "add", "origin", repo.to_str().unwrap()]);
    let clean = |old: &Candidates, now| repositories::clean(runner, &repo, old, now, true).unwrap();
    for (name, content) in [("different", "one\n  two\n"), ("same", "one\ntwo\n")] {
        commit(content);
        let remote = home.join(name);
        git(
            home,
            &[
                "clone",
                "--bare",
                "--single-branch",
                repo.to_str().unwrap(),
                remote.to_str().unwrap(),
            ],
        );
        git(
            &repo,
            &["remote", "set-url", "origin", remote.to_str().unwrap()],
        );
        let inventory = || git(&repo, &["cat-file", "--batch-all-objects", "--batch-check"]);
        let before = inventory();
        let (_, preview) =
            repositories::clean(runner, &repo, &Candidates::new(), INTERVAL, false).unwrap();
        assert_eq!(inventory(), before, "dry run left objects behind");
        let (_, first) = clean(&Candidates::new(), INTERVAL);
        assert_eq!(inventory(), before, "apply left probe objects behind");
        assert!(first.keys().eq(preview.keys()));
        if name == "different" {
            assert!(first.is_empty());
            git(&repo, &["reset", "--hard", "HEAD^"]);
        } else {
            assert_eq!(first.len(), 1);
            let (entries, next) = clean(&first, 2 * INTERVAL);
            assert!(next.is_empty());
            assert_eq!(entries[0].result, format!("removed squash-merged {head}"));
        }
    }
}

#[test]
fn interrupted_cache_waits_for_child_and_releases_lock() {
    use std::os::unix::process::ExitStatusExt;
    if getuid().is_root() {
        return;
    }
    for (name, signal) in [("TERM", SIGTERM), ("INT", SIGINT)] {
        let dir = fixture();
        let home = dir.path();
        script(
            home,
            "df",
            &format!(
                "test -d .local/state/dotfiles/hygiene.lock || exit 1\necho $$ > pid\ntrap '/bin/sleep 0.05; : > stopped; exit 0' TERM\nkill -{name} \"$PPID\"\n/bin/sleep 3"
            ),
        );
        let output = isolated(home, "signal").output().unwrap();
        assert_eq!(
            output.status.signal(),
            Some(signal),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(home.join("stopped").exists());
        let child = fs::read_to_string(home.join("pid")).unwrap();
        let pid = Pid::from_raw(child.trim().parse().unwrap()).unwrap();
        assert_eq!(
            rustix::process::test_kill_process(pid),
            Err(rustix::io::Errno::SRCH)
        );
        assert!(!home.join(".local/state/dotfiles/hygiene.lock").exists());
        assert!(!home.join(".local/state/dotfiles/hygiene.json").exists());
    }
}

fn receipts(runner: &Runner) {
    let home = runner.home;
    let now = OffsetDateTime::now_utc();
    let dir = home.join(".local/state/dotfiles");
    let state = dir.join("hygiene.json");
    let log = logs(home).join(format!("hygiene-{}.log", now.date()));
    let apply = ["--apply".into(), "--scheduled".into()];
    assert!(run(home, &["--bad".into()]).is_err());
    let dry = hygiene(runner, &[], now).unwrap();
    assert!(dry.contains("\"apply\": false"));
    assert!(!state.exists() && !log.exists());
    fs::create_dir(dir.join("hygiene.lock")).unwrap();
    assert!(
        hygiene(runner, &apply, now)
            .unwrap_err()
            .to_string()
            .contains("hygiene lock exists")
    );
    fs::remove_dir(dir.join("hygiene.lock")).unwrap();
    fs::write(&state, "broken").unwrap();
    directory(&logs(home)).unwrap();
    let large = logs(home).join("active.log");
    fs::write(&large, format!("{}\ntail\n", "x".repeat(CAP as usize))).unwrap();
    let notes = logs(home).join("notes.txt");
    fs::copy(&large, &notes).unwrap();
    symlink(&notes, logs(home).join("linked.log")).unwrap();
    let small = logs(home).join("small.log");
    fs::write(&small, "short\n").unwrap();
    let old = logs(home).join("software-update-history-2001-01-01.log");
    fs::write(&old, "old").unwrap();
    let output = hygiene(runner, &apply, now).unwrap();
    assert_eq!(output.matches("capped from").count(), 1);
    assert_eq!(fs::read_to_string(small).unwrap(), "short\n");
    assert_eq!(notes.metadata().unwrap().len(), CAP + 6);
    assert_eq!(fs::read_to_string(large).unwrap(), "tail\n");
    assert!(!old.exists());
    let first = fs::read(&log).unwrap();
    assert_eq!(
        fs::metadata(&log).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        hygiene(runner, &apply, now)
            .unwrap()
            .contains("next run is not due")
    );
    let mut flags = apply.to_vec();
    flags.push("--dry-run".into());
    assert!(hygiene(runner, &flags, now).unwrap().contains("dry_run=1"));
    assert_eq!(fs::read(&log).unwrap(), first);
    let mut data = read_state(&state, true).unwrap();
    data.last_run = 0;
    fs::write(&state, serde_json::to_vec(&data).unwrap()).unwrap();
    assert!(
        hygiene(runner, &apply, now)
            .unwrap()
            .contains("Cache cleanup is not due.")
    );
    assert_eq!(
        fs::read_to_string(log)
            .unwrap()
            .matches("\"startedAt\"")
            .count(),
        2
    );
    script(home, "pnpm", "echo bad >&2; exit 7");
    let error = hygiene(runner, &apply[..1], now).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("1 hygiene check failed: cache cleanup: pnpm store prune exited 7")
    );
    let retry = read_state(&state, true).unwrap();
    assert_eq!(retry.last_run, 0);
    assert_eq!(retry.last_cache, data.last_cache);
    assert!(!dir.join("hygiene.lock").exists());
}

fn age(path: &Path) {
    File::open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(100 * 86400))
        .unwrap();
}

fn aliased_home(runner: &Runner) {
    let root = runner.home;
    symlink(root.join("real"), root.join("alias")).unwrap();
    let home = root.join("alias/user");
    fs::create_dir_all(root.join("real/user")).unwrap();
    let build = |repo: PathBuf| {
        let dir = repo.join("target");
        fs::create_dir_all(&dir).unwrap();
        git(&repo, &["init", "-b", "main"]);
        fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        let tag = dir.join("CACHEDIR.TAG");
        fs::write(&tag, "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
        age(&tag);
        age(&dir);
        dir
    };
    let allowed = build(home.join("projects/pkg"));
    let outside = build(root.join("outside/worktrees/pkg"));
    symlink(root.join("outside"), home.join(".claude")).unwrap();
    let runner = Runner {
        home: &home,
        signal: Arc::default(),
    };
    let (log, errors) = cache::cleanup(&runner, true, Duration::from_secs(10)).unwrap();
    assert!(errors.is_empty(), "{log}");
    assert!(!allowed.exists(), "{log}");
    assert!(outside.exists(), "{log}");
}

fn caches(runner: &Runner) {
    let home = runner.home;
    let stale = home.join("Library/Logs/CoreSimulator/old.log");
    aged(&stale, 15);
    let tmp = home.join(".codex/.tmp");
    fs::create_dir_all(&tmp).unwrap();
    for name in ["old", "keep.lock", "new"] {
        let file = tmp.join(name);
        fs::write(&file, "data").unwrap();
        if name != "new" {
            age(&file);
        }
    }
    let outside = home.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("protected"), "data").unwrap();
    age(&outside.join("protected"));
    symlink(&outside, home.join(".codex/visualizations")).unwrap();
    symlink(&outside, tmp.join("link")).unwrap();
    script(
        home,
        "mise",
        "if [ \"$1\" = --version ]; then echo 2026.10.8; else exit 8; fi",
    );
    let cli = home.join(".claude/remote/ccd-cli");
    fs::create_dir_all(&cli).unwrap();
    for name in ["old", "active", "new"] {
        fs::write(cli.join(name), "v").unwrap();
        if name != "new" {
            age(&cli.join(name));
        }
    }
    script(
        home,
        "pgrep",
        "case \"$2\" in *active) exit 0;; *) exit 1;; esac",
    );
    let repo = home.join("projects/pkg");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join(".gitignore"), "target/\n").unwrap();
    for name in ["target", ".build"] {
        let dir = repo.join(name);
        fs::create_dir(&dir).unwrap();
        let tag = dir.join("CACHEDIR.TAG");
        fs::write(&tag, "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
        age(&tag);
        age(&dir);
    }
    let (dry, errors) = cache::cleanup(runner, false, Duration::from_secs(10)).unwrap();
    assert!(errors.is_empty(), "{dry}");
    assert!(dry.contains("would remove 1 files") && dry.contains("skip mise prune"));
    assert!(stale.exists() && !dry.contains(".codex/.tmp"));
    assert!(tmp.join("old").exists() && cli.join("old").exists() && repo.join("target").exists());
    let (report, errors) = cache::cleanup(runner, true, Duration::from_secs(10)).unwrap();
    assert!(errors.is_empty(), "{report}");
    assert!(!stale.exists() && !report.contains(".codex/.tmp"));
    assert!(!cli.join("old").exists() && !repo.join("target").exists());
    for path in [
        tmp.join("old"),
        tmp.join("link"),
        tmp.join("keep.lock"),
        tmp.join("new"),
        outside.join("protected"),
        cli.join("active"),
        cli.join("new"),
        repo.join(".build"),
    ] {
        assert!(path.exists(), "{}", path.display());
    }
    let (_, errors) = cache::cleanup(runner, true, Duration::ZERO).unwrap();
    assert_eq!(errors, ["timed out after 0ms"]);
}

fn git(repo: &Path, args: &[&str]) -> String {
    let reply = Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .output()
        .unwrap();
    assert!(
        reply.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&reply.stderr)
    );
    String::from_utf8(reply.stdout).unwrap().trim().into()
}

fn repositories(runner: &Runner) {
    let home = runner.home;
    let repo = home.join("projects/org/repo");
    let tree = home.join("projects/org/tree");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["commit", "--allow-empty", "-m", "initial"]);
    git(&repo, &["remote", "add", "origin", repo.to_str().unwrap()]);
    git(
        &repo,
        &["worktree", "add", "-b", "done", tree.to_str().unwrap()],
    );
    let remote = home.join("origin");
    git(
        home,
        &[
            "clone",
            "--bare",
            repo.to_str().unwrap(),
            remote.to_str().unwrap(),
        ],
    );
    git(&remote, &["branch", "-d", "done"]);
    git(
        &repo,
        &["remote", "set-url", "origin", remote.to_str().unwrap()],
    );
    git(&repo, &["branch", "release/stable"]);
    assert_eq!(
        repositories::discover(&home.join("projects"), 2).unwrap(),
        vec![repo.clone()]
    );
    let now = (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64;
    let clean =
        |old: &Candidates, when, apply| repositories::clean(runner, &repo, old, when, apply);
    let (_, first) = clean(&Candidates::new(), now, true).unwrap();
    assert_eq!(first.len(), 1);
    let later = now + INTERVAL + 86400000;
    let binary = home.join("bin/git");
    fs::remove_file(&binary).unwrap();
    script(
        home,
        "git",
        r#"if [ "$1" = ls-files ]; then printf 'ignored-\377\000'; exit 0; fi
exec /usr/bin/git "$@""#,
    );
    git(&repo, &["branch", "unrelated"]);
    let (entries, next) = clean(&first, later, true).unwrap();
    assert!(tree.exists());
    assert!(
        entries
            .iter()
            .any(|e| e.target == tree && e.result == "ignored local files retained")
    );
    assert_eq!(next.len(), 1);
    assert!(next.keys().any(|key| key.contains("refs/heads/unrelated")));
    git(&repo, &["branch", "-d", "unrelated"]);
    fs::remove_file(&binary).unwrap();
    symlink("/usr/bin/git", binary).unwrap();
    fs::write(tree.join("new"), "local").unwrap();
    assert!(clean(&first, later, true).unwrap().1.is_empty());
    fs::remove_file(tree.join("new")).unwrap();
    script(home, "lsof", "exit 1");
    assert!(clean(&first, later, true).is_err());
    script(
        home,
        "lsof",
        "printf 'n/idle\\0'; if [ -e visited ]; then printf 'n%s/projects/org/tree\\0' \"$HOME\"; fi; : > visited",
    );
    assert!(
        clean(&first, later, true)
            .unwrap()
            .0
            .iter()
            .any(|e| e.result == "state changed; retained")
    );
    assert!(tree.exists());
    script(home, "lsof", "printf 'n/idle\\0'");
    assert!(
        clean(&first, later, false)
            .unwrap()
            .0
            .iter()
            .any(|e| e.result == "would remove")
    );
    assert!(tree.exists());
    assert!(clean(&first, later, true).unwrap().1.is_empty());
    assert!(!tree.exists());
    let (_, branches) = clean(&first, later, true).unwrap();
    assert_eq!(branches.len(), 1);
    clean(&branches, later + INTERVAL, true).unwrap();
    assert!(git(&repo, &["for-each-ref", "refs/heads/done"]).is_empty());
    assert!(!git(&repo, &["for-each-ref", "refs/heads/release/stable"]).is_empty());
}
