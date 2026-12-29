use super::*;

struct Checkout {
    repo: PathBuf,
    tree: PathBuf,
    origin: PathBuf,
}

impl Checkout {
    fn new(home: &Path) -> Self {
        let repo = home.join("projects/org/project");
        let tree = home.join("projects/org/project-stray");
        let origin = home.join("origin");
        fs::create_dir_all(repo.join("nested")).unwrap();
        git(&repo, &["init", "-b", "main"]);
        fs::write(repo.join("nested/file"), "initial\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "initial"]);
        git(home, &["clone", "--bare", repo.to_str().unwrap(), "origin"]);
        git(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git(
            &repo,
            &["worktree", "add", "-b", "done", tree.to_str().unwrap()],
        );
        Self { repo, tree, origin }
    }
}

fn clock() -> i64 {
    (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

#[test]
fn process_and_checkout_guards_precede_remote_access() {
    check("guards");
}

pub(super) fn guards(runner: &Runner) {
    let h = runner.home;
    let Checkout { repo, tree, .. } = Checkout::new(h);
    let path = tree.to_str().unwrap();
    let clean = || repositories::clean(runner, &repo, &Candidates::new(), clock(), true);
    symlink(&repo, h.join("projects/link")).unwrap();
    fs::create_dir_all(h.join("projects/org/deep/more/.git")).unwrap();
    assert_eq!(
        repositories::discover(&h.join("projects"), 2).unwrap(),
        std::slice::from_ref(&repo)
    );
    script(h, "lsof", "exit 0");
    assert!(
        clean()
            .err()
            .unwrap()
            .to_string()
            .contains("process activity unavailable")
    );
    script(h, "lsof", "exit 1");
    assert!(
        clean()
            .err()
            .unwrap()
            .to_string()
            .contains("retained local work")
    );
    script(
        h,
        "lsof",
        r#"test "$1" = -w || exit 2
printf 'p1\0n%s/nested/file\0' "$HOME/projects/org/project-stray""#,
    );
    let (entries, candidates) = clean().unwrap();
    assert!(
        candidates.is_empty()
            && entries
                .iter()
                .any(|e| e.result == "active process or open file")
    );
    script(h, "lsof", "printf 'n/idle\\0'");
    fs::write(repo.join(".git/info/exclude"), ".env\nnode_modules/\n").unwrap();
    fs::write(tree.join(".env"), "local").unwrap();
    assert!(clean().unwrap().1.is_empty());
    fs::remove_file(tree.join(".env")).unwrap();
    fs::create_dir(tree.join("node_modules")).unwrap();
    fs::write(tree.join("node_modules/generated"), "regenerable").unwrap();
    assert_eq!(clean().unwrap().1.len(), 1);
    git(&repo, &["worktree", "lock", path]);
    assert!(clean().unwrap().1.is_empty());
    git(&repo, &["worktree", "unlock", path]);
    assert_eq!(clean().unwrap().1.len(), 1);
    fs::remove_file(h.join("bin/git")).unwrap();
    script(
        h,
        "git",
        r#"case "$1" in ls-remote|remote) : > "$HOME/network"; exit 1;; esac
exec /usr/bin/git "$@""#,
    );
    git(&repo, &["config", "--local", "dotfiles.hygiene", "skip"]);
    let (entries, candidates) = clean().unwrap();
    assert!(candidates.is_empty() && tree.exists());
    assert_eq!(entries[0].result, "excluded by local dotfiles.hygiene=skip");
    git(&repo, &["config", "--unset", "dotfiles.hygiene"]);
    git(&repo, &["worktree", "remove", path]);
    git(&repo, &["branch", "-d", "done"]);
    let (entries, candidates) = clean().unwrap();
    assert!(entries.is_empty() && candidates.is_empty());
    assert!(!h.join("network").exists() && repo.join("nested/file").exists());
}

#[test]
fn recreated_tree_nested_file_and_index_restart_grace() {
    check("activity");
}

pub(super) fn activity(runner: &Runner) {
    let Checkout { repo, tree, .. } = Checkout::new(runner.home);
    let clean = |old: &Candidates, now| repositories::clean(runner, &repo, old, now, true).unwrap();
    let path = tree.to_str().unwrap();
    let first = clean(&Candidates::new(), clock() - 2 * INTERVAL).1;
    git(&repo, &["worktree", "remove", path]);
    git(&repo, &["worktree", "add", path, "done"]);
    let index = PathBuf::from(git(&tree, &["rev-parse", "--absolute-git-dir"])).join("index");
    let mut now = clock();
    let mut prior = first;
    for changed in [None, Some(tree.join("nested/file")), Some(index)] {
        if let Some(file) = changed {
            File::open(file)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_millis(now as u64 - 1000))
                .unwrap();
        }
        let (entries, next) = clean(&prior, now);
        assert!(
            tree.exists()
                && entries
                    .iter()
                    .any(|e| e.result.contains("changed within three days"))
        );
        assert_eq!(next.values().next().unwrap().since, now);
        assert!(git(&tree, &["status", "--porcelain"]).is_empty());
        prior = next;
        now += 2 * INTERVAL;
    }
    let since = prior.values().next().unwrap().since;
    clean(&prior, since + INTERVAL - 1);
    assert!(tree.exists());
    fs::remove_file(runner.home.join("bin/git")).unwrap();
    script(
        runner.home,
        "git",
        r#"if test "$1 $2" = "worktree remove"; then
    test "$#" = 3 && test "$3" = "$HOME/projects/org/project-stray" || exit 2
fi
exec /usr/bin/git "$@""#,
    );
    let (entries, _) = clean(&prior, since + INTERVAL);
    assert!(!tree.exists() && entries.iter().any(|e| e.result == "removed"));
}

#[test]
fn remote_failure_missing_history_and_changed_head_keep_local_work() {
    check("remote");
}

pub(super) fn remote(runner: &Runner) {
    let h = runner.home;
    let Checkout { repo, tree, origin } = Checkout::new(h);
    let clean = |old: &Candidates, now, apply| repositories::clean(runner, &repo, old, now, apply);
    let now = clock() + INTERVAL;
    let later = now + INTERVAL;
    git(&tree, &["push", "-u", "origin", "done"]);
    git(&repo, &["branch", "release/stable"]);
    assert!(clean(&Candidates::new(), now, true).unwrap().1.is_empty());
    git(&origin, &["branch", "-d", "done"]);
    let first = clean(&Candidates::new(), now, false).unwrap().1;
    assert_eq!(first.len(), 1);
    clean(&first, later, false).unwrap();
    assert!(tree.exists() && !git(&repo, &["for-each-ref", "refs/remotes/origin/done"]).is_empty());
    fs::remove_file(h.join("bin/git")).unwrap();
    for (case, script_body) in [
        ("ls-remote", r#"if test "$1" = ls-remote; then exit 1; fi"#),
        ("cat-file", r#"if test "$1" = cat-file; then exit 1; fi"#),
        (
            "activity",
            r#"if test "$2" = --absolute-git-dir; then echo "$HOME/missing"; exit 0; fi"#,
        ),
    ] {
        script(
            h,
            "git",
            &format!("{script_body}\nexec /usr/bin/git \"$@\""),
        );
        let result = clean(&first, later, true);
        if case == "cat-file" {
            assert_eq!(
                result.unwrap().0[0].result,
                "remote default history missing locally; retained for normal sync"
            );
        } else {
            assert!(result.is_err(), "{case}");
        }
        assert!(tree.exists());
    }
    fs::remove_file(h.join("bin/git")).unwrap();
    symlink("/usr/bin/git", h.join("bin/git")).unwrap();
    fs::write(tree.join("nested/file"), "unmerged\n").unwrap();
    git(&tree, &["commit", "-am", "new"]);
    git(&tree, &["push", "-u", "origin", "done"]);
    git(&repo, &["push", "origin", "--delete", "done"]);
    assert!(clean(&first, later, true).unwrap().1.is_empty() && tree.exists());
    git(&tree, &["push", "origin", "HEAD:main"]);
    let next = clean(&first, later, true).unwrap().1;
    assert!(tree.exists() && next.values().next().unwrap().since == later);
    git(&repo, &["worktree", "remove", tree.to_str().unwrap()]);
    let branch = clean(&Candidates::new(), later, true).unwrap().1;
    let (entries, wait) = clean(&branch, later + INTERVAL, true).unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e.target == Path::new("refs/heads/done")
                && e.result == "local default branch is behind the remote; pull before removal")
    );
    assert_eq!(git(&repo, &["rev-parse", "refs/heads/done"]).len(), 40);
    git(&repo, &["merge", "--ff-only", "origin/main"]);
    assert!(
        clean(&wait, later + 2 * INTERVAL, true)
            .unwrap()
            .0
            .iter()
            .any(|e| e.result == "removed")
    );
    assert!(!git(&repo, &["for-each-ref", "refs/heads/release/stable"]).is_empty());
}

#[test]
fn scheduled_report_names_unmerged_detached_and_outside_worktrees() {
    check("detached");
}

pub(super) fn detached(runner: &Runner) {
    let h = runner.home;
    let Checkout { repo, tree, .. } = Checkout::new(h);
    let outside = h.join("outside");
    git(
        &repo,
        &["worktree", "add", "--detach", outside.to_str().unwrap()],
    );
    git(&tree, &["switch", "--detach"]);
    git(&repo, &["branch", "-d", "done"]);
    let clean = || repositories::clean(runner, &repo, &Candidates::new(), clock(), false).unwrap();
    let (entries, first) = clean();
    assert_eq!(first.len(), 1);
    assert!(
        entries
            .iter()
            .any(|e| e.target == outside && e.result == "outside cleanup roots")
    );
    git(&tree, &["commit", "--allow-empty", "-m", "unpushed"]);
    assert!(clean().1.is_empty());
    let now = OffsetDateTime::now_utc();
    hygiene(runner, &["--apply".into(), "--scheduled".into()], now).unwrap();
    let report = fs::read_to_string(logs(h).join(format!("hygiene-{}.log", now.date()))).unwrap();
    assert!(report.contains("project-stray") && report.contains("HEAD not in remote default"));
    assert!(tree.exists() && outside.exists());
}

#[test]
fn exact_squash_needs_complete_history_and_no_later_work() {
    check("landed");
}

pub(super) fn landed(runner: &Runner) {
    let h = runner.home;
    let Checkout { repo, tree, .. } = Checkout::new(h);
    let clean =
        |prior: &Candidates, now| repositories::clean(runner, &repo, prior, now, true).unwrap();
    let now = clock() + 2 * INTERVAL;
    for text in ["one\n", "one\ntwo\n"] {
        fs::write(tree.join("nested/file"), text).unwrap();
        git(&tree, &["commit", "-am", text]);
    }
    let head = git(&tree, &["rev-parse", "HEAD"]);
    fs::write(repo.join("nested/file"), "one\nedited\n").unwrap();
    git(&repo, &["commit", "-am", "different"]);
    git(&repo, &["push", "origin", "main"]);
    assert!(clean(&Candidates::new(), now).1.is_empty());
    fs::write(repo.join("nested/file"), "one\ntwo\n").unwrap();
    git(&repo, &["commit", "--amend", "-am", "landed"]);
    let remote = h.join("landed");
    git(
        h,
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
    git(&repo, &["branch", "merged"]);
    fs::remove_file(h.join("bin/git")).unwrap();
    script(
        h,
        "git",
        "if test \"$1\" = log; then exit 1; fi\nexec /usr/bin/git \"$@\"",
    );
    let partial = clean(&Candidates::new(), now).1;
    assert_eq!(partial.len(), 1);
    assert!(partial.keys().next().unwrap().contains("refs/heads/merged"));
    fs::remove_file(h.join("bin/git")).unwrap();
    symlink("/usr/bin/git", h.join("bin/git")).unwrap();
    git(&repo, &["branch", "-d", "merged"]);
    fs::write(tree.join("late"), "unmerged").unwrap();
    git(&tree, &["add", "late"]);
    git(&tree, &["commit", "-m", "late"]);
    assert!(clean(&Candidates::new(), now).1.is_empty());
    git(&repo, &["worktree", "remove", tree.to_str().unwrap()]);
    assert!(clean(&Candidates::new(), now).1.is_empty());
    git(&repo, &["branch", "exact", &head]);
    git(&repo, &["worktree", "add", tree.to_str().unwrap(), "exact"]);
    let first = clean(&Candidates::new(), now).1;
    assert!(tree.exists() && first.len() == 1);
    let (entries, _) = clean(&first, now + INTERVAL);
    assert!(
        entries
            .iter()
            .any(|e| e.result == format!("removed squash-merged {head}"))
    );
    assert!(!tree.exists() && !git(&repo, &["for-each-ref", "refs/heads/exact"]).is_empty());
    let branches = clean(&Candidates::new(), now + INTERVAL).1;
    let (entries, _) = clean(&branches, now + 2 * INTERVAL);
    assert!(
        entries
            .iter()
            .any(|e| e.result == format!("removed squash-merged {head}"))
    );
    assert!(git(&repo, &["for-each-ref", "refs/heads/exact"]).is_empty());
    assert!(!git(&repo, &["for-each-ref", "refs/heads/done"]).is_empty());
}
