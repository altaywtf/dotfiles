use super::*;

const RUN: &str = "--scheduled --verify";
const ENROLL: &str = "--enroll --discover-history";
const BOTH: &[&str] = &["transcripts", "codex-history"];

impl Fixture {
    /// Older commands accept the empty config of `new`. Enrollment does not.
    fn configured() -> Self {
        let f = Self::new();
        fs::write(f.config(), "# synthetic\n").unwrap();
        f
    }

    fn config(&self) -> PathBuf {
        self.home.join(".config/fnox/transcripts.toml")
    }

    /// Lists one fresh snapshot of the current export for each tag.
    fn remote(&self, tags: &[&str]) {
        let host = String::from_utf8(output(&mut Command::new("/bin/hostname")).unwrap()).unwrap();
        let time = (time::OffsetDateTime::now_utc() + time::Duration::hours(1))
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();
        let snapshots: Vec<_> = tags
            .iter()
            .map(|tag| {
                serde_json::json!({"short_id":"abc","id":"a".repeat(64),"hostname":host.trim(),"time":time,
                    "tags":[tag],"paths":[self.dir.join("recall/recall-1.jsonl")]})
            })
            .collect();
        fs::write(
            self.home.join("snapshots"),
            serde_json::to_vec(&snapshots).unwrap(),
        )
        .unwrap();
    }

    fn has(&self, marker: &str) -> bool {
        self.dir.join(marker).exists()
    }

    fn history(&self, name: &str) {
        sql(
            &self.root.join(name),
            "CREATE TABLE thread_items(thread_id TEXT); INSERT INTO thread_items VALUES ('test');",
        );
    }

    fn uploads(&self, tag: &str) -> usize {
        self.calls().lines().filter(|line| *line == tag).count()
    }

    fn error(&self, args: &str) -> String {
        let (code, error) = self.run(args).unwrap_err();
        assert_eq!(code, 1, "{error}");
        error
    }
}

#[test]
fn installed_help_describes_the_operation_without_starting_it() {
    let f = Fixture::new();
    let help = f.run("--help").unwrap();
    assert!(
        help.lines()
            .any(|line| line.trim() == "dotfiles transcripts --scheduled --verify")
    );
    assert!(!f.dir.exists() && !f.home.join("calls").exists());
}

#[test]
fn the_scheduler_must_use_the_enrolled_history_directory() {
    let f = Fixture::configured();
    f.run(ENROLL).unwrap();
    f.remote(&["transcripts"]);
    fs::write(f.home.join("default-root"), "").unwrap();
    assert!(f.error(ENROLL).contains("CODEX_HOME"));
    assert!(f.error(RUN).contains("CODEX_HOME"));
    assert!(!f.has("codex-history"));
    fs::remove_file(f.home.join("default-root")).unwrap();
    f.run(RUN).unwrap();
}

#[test]
fn trailing_separators_do_not_change_the_enrolled_directory() {
    let mut f = Fixture::configured();
    let root = f.root.clone();
    f.root.push("");
    f.run(ENROLL).unwrap();
    assert_ne!(f.root.as_os_str(), root.as_os_str());
    f.root = root;
    f.history("thread_history_1.sqlite");
    f.remote(BOTH);
    f.run(ENROLL).unwrap();
    f.run(RUN).unwrap();
    assert_eq!(f.uploads("codex-history"), 1);
}

#[test]
fn the_separate_scheduled_step_discovers_history_without_a_verified_run() {
    let f = Fixture::configured();
    f.run(ENROLL).unwrap();
    let history = "--history --scheduled";
    f.history("thread_history_x.sqlite");
    f.run(history).unwrap();
    assert!(!f.home.join("calls").exists());
    assert!(f.has("codex-history-discovery") && !f.has("codex-history"));

    f.history("thread_history_1.sqlite");
    f.run(history).unwrap();
    assert!(!f.has("codex-history-discovery") && f.has("codex-history"));
    f.run(history).unwrap();
    assert_eq!(f.uploads("codex-history"), 1);
    fs::remove_file(f.dir.join("codex-history")).unwrap();
    fs::remove_file(f.dir.join("history-uploaded")).unwrap();
    f.run(history).unwrap();
    assert_eq!(f.uploads("codex-history"), 1);
    assert!(!f.has("codex-history") && !f.has("codex-history-discovery"));
}

#[test]
fn a_current_receipt_cannot_hide_a_different_scheduled_history_root() {
    let f = Fixture::configured();
    f.run(ENROLL).unwrap();
    f.history("thread_history_1.sqlite");
    f.remote(BOTH);
    f.run(RUN).unwrap();
    fs::write(f.home.join("default-root"), "").unwrap();
    assert!(f.error("--history --scheduled").contains("CODEX_HOME"));
    assert_eq!(f.uploads("codex-history"), 1);
}

#[test]
fn a_separate_discovery_step_rechecks_consent_before_upload() {
    let f = Fixture::configured();
    f.run(ENROLL).unwrap();
    f.history("thread_history_1.sqlite");
    fs::write(f.home.join("stop-history"), "").unwrap();
    assert!(f.error("--history --scheduled").contains("disabled"));
    assert!(!f.has("history-uploaded") && !f.home.join("calls").exists());
}

#[test]
fn withdrawing_consent_stops_the_next_upload() {
    for (when, history, archive) in [
        ("stop-history", 0, 1),
        ("stop-after-history", 1, 0),
        ("stop-archive", 1, 0),
    ] {
        let f = Fixture::configured();
        f.history("thread_history_1.sqlite");
        f.run(ENROLL).unwrap();
        f.remote(BOTH);
        fs::write(f.home.join(when), "").unwrap();
        f.error(RUN);
        assert_eq!(f.uploads("codex-history"), history, "{when}");
        assert_eq!(f.uploads("transcripts"), archive, "{when}");
    }
}

#[test]
fn a_destination_change_during_an_upload_cannot_confirm_either_source() {
    let f = Fixture::configured();
    f.history("thread_history_1.sqlite");
    f.run(ENROLL).unwrap();
    f.remote(BOTH);
    fs::write(f.home.join("reconfigure"), "# different repository").unwrap();
    assert!(f.error(RUN).contains("configuration changed"));
    assert!(!f.has("history-uploaded") && !f.has("uploaded"));
    assert_eq!(f.uploads("transcripts"), 0);
    fs::write(f.home.join("listing"), "").unwrap();
    f.run(RUN).unwrap();
    assert_eq!(f.uploads("codex-history"), 2);
    assert_eq!(f.uploads("transcripts"), 1);
}

#[test]
fn a_different_snapshot_does_not_confirm_todays_history() {
    let f = Fixture::configured();
    f.history("thread_history_1.sqlite");
    f.run(ENROLL).unwrap();
    f.remote(BOTH);
    f.run(RUN).unwrap();
    let path = f.home.join("snapshots");
    let mut list: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let previous = &mut list[1];
    previous["time"] = (time::OffsetDateTime::now_utc() - time::Duration::hours(30))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
        .into();
    previous["id"] = "b".repeat(64).into();
    fs::write(&path, serde_json::to_vec(&list).unwrap()).unwrap();
    assert!(f.error(RUN).contains("codex-history"));
    // Separate health checks still have a 48-hour window.
    f.run("--health").unwrap();
    // A legacy receipt has no ID. It can only refer to today's history.
    f.enable("history-uploaded");
    assert!(f.error(RUN).contains("codex-history"));
    list[1]["time"] = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
        .into();
    fs::write(&path, serde_json::to_vec(&list).unwrap()).unwrap();
    f.run(RUN).unwrap();
    // For an identified upload even a recent history with another ID fails.
    fs::write(f.dir.join("history-uploaded"), "a".repeat(64)).unwrap();
    assert!(f.error(RUN).contains("codex-history"));
    f.remote(BOTH);
    f.run(RUN).unwrap();
    assert_eq!(f.uploads("codex-history"), 1);
}

#[test]
fn missing_backup_summary_cannot_create_a_verified_receipt() {
    let f = Fixture::configured();
    f.run("--enroll").unwrap();
    f.remote(&["transcripts"]);
    fs::write(f.home.join("missing-summary"), "").unwrap();
    assert!(f.error(RUN).contains("snapshot ID"));
    assert!(!f.has("uploaded") && f.has("upload-attempt"));
}

#[test]
fn incompatible_flags_are_rejected_before_any_change() {
    let f = Fixture::configured();
    for args in [
        "--verify",
        "--history --verify",
        "--scheduled --verify --history",
        "--scheduled --verify --health",
        "--scheduled --enroll",
        "--enroll --verify",
        "--discover-history",
        "--scheduled --discover-history",
        "--unknown",
    ] {
        assert_eq!(f.run(args).unwrap_err().0, 2, "{args}");
    }
    assert!(!f.dir.exists());
}

#[test]
fn enrollment_repeats_safely_and_never_reverses_the_owner() {
    let f = Fixture::configured();
    f.run("--enroll").unwrap();
    assert!(f.has("enabled") && !f.has("codex-history-discovery"));
    assert_eq!(
        f.dir.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    for _ in 0..2 {
        f.run(ENROLL).unwrap();
        assert!(f.has("enabled") && f.has("codex-history-discovery"));
        assert!(!f.has("codex-history"));
    }

    fs::remove_file(f.dir.join("enabled")).unwrap();
    for args in ["--enroll", ENROLL] {
        assert!(f.error(args).contains("disabled after enrollment"));
        assert!(!f.has("enabled"));
    }

    f.enable("enabled");
    fs::remove_file(f.dir.join("codex-history-discovery")).unwrap();
    assert!(f.error(ENROLL).contains("Codex history was disabled"));
    assert!(!f.has("codex-history-discovery") && !f.has("codex-history"));
    f.run("--enroll").unwrap();
    assert!(!f.home.join("calls").exists());
}

#[test]
fn enrollment_adopts_existing_markers_without_changing_them() {
    let f = Fixture::configured();
    f.enable("enabled");
    f.enable("codex-history");
    f.run(ENROLL).unwrap();
    assert!(f.has("enabled") && f.has("codex-history"));
    assert!(!f.has("codex-history-discovery"));
    let records = || {
        ["enabled", "codex-history", "enrolled", "history-enrolled"]
            .map(|name| fs::metadata(f.dir.join(name)).unwrap().ino())
    };
    let before = records();
    f.run(ENROLL).unwrap();
    assert_eq!(records(), before);
    fs::remove_file(f.dir.join("codex-history")).unwrap();
    f.error(ENROLL);
}

#[test]
fn interrupted_enrollment_never_recreates_a_missing_opt_in() {
    // Reproduce every durable prefix of a fresh enrollment. If the owner
    // removed a marker, recovery cannot distinguish that from a failed write.
    let order = [
        "history-enrolled",
        "codex-history-discovery",
        "enrolled",
        "enabled",
    ];
    for count in 1..=order.len() {
        let f = Fixture::configured();
        for name in &order[..count] {
            f.enable(name);
        }
        fs::write(f.dir.join(order[0]), f.root.as_os_str().as_encoded_bytes()).unwrap();
        if count < order.len() {
            assert!(f.error(RUN).contains("schedule is disabled"));
            assert!(f.error(ENROLL).contains("owner"));
            assert!(f.error("--enroll").contains("owner"));
            for (index, name) in order.iter().enumerate() {
                assert_eq!(f.has(name), index < count, "after write {count}: {name}");
            }
            // Explicit recovery, with the owner opting back in.
            f.enable("enabled");
            if count == 1 {
                f.enable("codex-history-discovery");
            }
        }
        f.run(ENROLL).unwrap();
        assert!(order.iter().all(|name| f.has(name)));
        assert!(!f.home.join("calls").exists());
    }
}

#[test]
fn enrollment_cannot_change_sources_during_a_backup() {
    for name in ["history.lock", "lock"] {
        let f = Fixture::configured();
        f.run("--enroll").unwrap();
        let lock = Lock::at(f.dir.join(name), Duration::ZERO, |_| unreachable!()).unwrap();
        assert!(f.error(ENROLL).contains("busy"));
        assert!(!f.has("history-enrolled") && !f.has("codex-history-discovery"));
        drop(lock);
        f.run(ENROLL).unwrap();
        assert!(f.has("history-enrolled") && f.has("codex-history-discovery"));
    }
}

#[test]
fn a_separate_history_step_cannot_copy_another_enrolled_directory() {
    let f = Fixture::configured();
    f.history("thread_history_1.sqlite");
    f.enable("enabled");
    f.enable("codex-history");
    f.run(ENROLL).unwrap();
    fs::write(f.home.join("default-root"), "").unwrap();
    for args in ["--history", "--scheduled --history"] {
        assert!(f.error(args).contains("CODEX_HOME"));
    }
    assert!(!f.home.join("calls").exists());
    fs::remove_file(f.home.join("default-root")).unwrap();
    f.run("--scheduled --history").unwrap();
    assert_eq!(f.uploads("codex-history"), 1);
}

#[test]
fn a_missing_legacy_opt_in_cannot_be_inferred_from_old_backups() {
    for name in ["uploaded", "upload-attempt", "recall"] {
        let f = Fixture::configured();
        if name == "recall" {
            fs::create_dir_all(f.dir.join(name)).unwrap();
        } else {
            f.enable(name);
        }
        for args in ["--enroll", ENROLL] {
            assert!(f.error(args).contains("Transcript schedule"), "{name}");
            assert!(!f.has("enabled") && !f.has("codex-history-discovery"));
        }
    }
    for name in [
        "history-uploaded",
        "history-upload-attempt",
        "history-staging",
    ] {
        let f = Fixture::configured();
        f.enable("enabled");
        if name == "history-staging" {
            fs::create_dir_all(f.dir.join(name)).unwrap();
        } else {
            f.enable(name);
        }
        assert!(f.error(ENROLL).contains("Codex history"), "{name}");
        assert!(!f.has("enrolled") && !f.has("history-enrolled"));
        assert!(!f.has("codex-history") && !f.has("codex-history-discovery"));
        assert!(!f.home.join("calls").exists());
    }
}

#[test]
fn a_verified_archive_only_run_reports_that_history_is_off() {
    let f = Fixture::configured();
    f.history("thread_history_1.sqlite");
    f.enable("enabled");
    f.remote(&["transcripts"]);
    assert!(
        f.run(RUN)
            .unwrap()
            .contains("Codex history is not enrolled")
    );
    assert_eq!(f.uploads("codex-history"), 0);
    assert!(!f.has("codex-history") && !f.has("codex-history-discovery"));
}

#[test]
fn a_disabled_schedule_fails_only_the_verified_run() {
    let f = Fixture::configured();
    f.history("thread_history_1.sqlite");
    f.remote(BOTH);
    assert!(f.error(RUN).contains("schedule is disabled"));
    assert!(!f.dir.exists());
    f.enable("codex-history");
    assert!(f.error(RUN).contains("schedule is disabled"));
    for args in ["--scheduled", "--scheduled --history"] {
        assert_eq!(f.run(args).unwrap(), "");
    }
    assert!(!f.home.join("calls").exists() && !f.home.join("queries").exists());
}

#[test]
fn unusable_config_stops_enrollment_and_verified_runs() {
    let f = Fixture::configured();
    let config = f.config();
    let other = f.home.join("other.toml");
    fs::write(&other, "# synthetic\n").unwrap();
    for kind in [
        "missing",
        "empty",
        "directory",
        "symlink",
        "hardlink",
        "writable",
    ] {
        fs::remove_file(&config).unwrap();
        match kind {
            "missing" => (),
            "empty" => fs::write(&config, "").unwrap(),
            "directory" => fs::create_dir(&config).unwrap(),
            "symlink" => symlink(&other, &config).unwrap(),
            "hardlink" => fs::hard_link(&other, &config).unwrap(),
            _ => {
                fs::write(&config, "# synthetic\n").unwrap();
                fs::set_permissions(&config, fs::Permissions::from_mode(0o666)).unwrap();
            }
        }
        f.error("--enroll");
        assert!(!f.dir.exists(), "{kind}");
        f.enable("enabled");
        f.error(RUN);
        assert!(!f.home.join("calls").exists(), "{kind}");
        fs::remove_dir_all(&f.dir).unwrap();
        if kind == "directory" {
            fs::remove_dir(&config).unwrap();
        } else if kind != "missing" {
            fs::remove_file(&config).unwrap();
        }
        fs::write(&config, "# synthetic\n").unwrap();
    }
    // The older command keeps its local archive without a remote.
    fs::remove_file(&config).unwrap();
    f.enable("enabled");
    f.run("--scheduled").unwrap();
    assert_eq!(f.calls(), "index\nexport\nverify\n");
}

#[test]
fn unsafe_markers_are_errors_instead_of_consent() {
    for marker in ["enabled", "codex-history-discovery", "codex-history"] {
        for kind in ["directory", "symlink", "writable"] {
            let f = Fixture::configured();
            f.history("thread_history_1.sqlite");
            f.run("--enroll").unwrap();
            let path = f.dir.join(marker);
            if path.exists() {
                fs::remove_file(&path).unwrap();
            }
            match kind {
                "directory" => fs::create_dir(&path).unwrap(),
                "symlink" => symlink(f.config(), &path).unwrap(),
                _ => {
                    fs::write(&path, "").unwrap();
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
                }
            }
            for args in [RUN, ENROLL] {
                let error = f.error(args);
                assert!(error.contains("unsafe path"), "{marker} {kind}: {error}");
            }
            let calls = fs::read_to_string(f.home.join("calls")).unwrap_or_default();
            assert!(!calls.contains("codex-history"), "{marker} {kind}");
        }
    }
}

#[test]
fn discovery_waits_for_a_numbered_database_and_then_requires_it() {
    let f = Fixture::configured();
    f.run(ENROLL).unwrap();
    f.remote(&["transcripts"]);
    fs::remove_dir(&f.root).unwrap();
    let report = f.run(RUN).unwrap();
    assert!(report.contains("No Codex history database"), "{report}");
    let mut calls = "index\nexport\nverify\ntranscripts\nverify\n".to_owned();
    assert_eq!(f.calls(), calls);

    fs::create_dir(&f.root).unwrap();
    f.history("thread_history_x.sqlite");
    symlink(
        "thread_history_x.sqlite",
        f.root.join("thread_history_3.sqlite"),
    )
    .unwrap();
    let report = f.run(RUN).unwrap();
    assert!(
        report.contains("Ignored 2 Codex history entries"),
        "{report}"
    );
    assert!(f.has("codex-history-discovery") && !f.has("codex-history"));
    calls.push_str("verify\n");
    assert_eq!(f.calls(), calls);

    f.history("thread_history_1.sqlite");
    f.remote(BOTH);
    f.run(RUN).unwrap();
    assert!(!f.has("codex-history-discovery") && f.has("codex-history"));
    f.run(RUN).unwrap();
    calls.push_str("codex-history\nverify\nverify\n");
    assert_eq!(f.calls(), calls);

    // Today's receipt cannot hide that the last database disappeared.
    fs::remove_file(f.root.join("thread_history_1.sqlite")).unwrap();
    assert!(f.has("history-uploaded"));
    for _ in 0..2 {
        let error = f.error(RUN);
        assert!(error.contains("required history database"), "{error}");
        assert!(error.contains("remote verification skipped"), "{error}");
    }
    assert_eq!(f.run("--scheduled --history").unwrap(), "");
    assert_eq!(f.calls(), calls);
}

#[test]
fn one_failed_source_does_not_hold_back_the_other() {
    let f = Fixture::configured();
    f.run("--enroll").unwrap();
    f.enable("codex-history");
    sql(
        &f.root.join("thread_history_1.sqlite"),
        "CREATE TABLE thread_items(thread_id TEXT);",
    );
    let error = f.error(RUN);
    assert!(error.contains("Codex history: recall failed"), "{error}");
    assert!(!error.contains("Transcript archive:"), "{error}");
    assert_eq!(f.calls(), "index\nexport\nverify\ntranscripts\n");
    assert!(!f.home.join("queries").exists());
}

#[test]
fn success_requires_a_remote_that_lists_the_backup() {
    let f = Fixture::configured();
    f.run("--enroll").unwrap();
    f.remote(&[]);
    assert!(f.error(RUN).contains("transcripts missing or stale"));
    f.remote(&["transcripts"]);
    f.run(RUN).unwrap();
    assert_eq!(f.uploads("transcripts"), 1);
}

#[test]
fn inaccessible_state_is_an_error() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let f = Fixture::configured();
    f.run(ENROLL).unwrap();
    let mode = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(&f.dir, 0);
    let results = [f.run(RUN), f.run("--enroll")];
    mode(&f.dir, 0o700);
    for result in results {
        assert_eq!(result.unwrap_err().0, 1);
    }
    assert!(!f.home.join("calls").exists());

    mode(&f.root, 0);
    let result = f.run(RUN);
    mode(&f.root, 0o700);
    assert!(result.unwrap_err().1.contains("Codex history: "));
    assert!(f.has("codex-history-discovery") && f.has("uploaded"));
}

#[test]
fn a_changed_config_does_not_reuse_receipts() {
    let f = Fixture::configured();
    f.history("thread_history_1.sqlite");
    f.run(ENROLL).unwrap();
    f.remote(BOTH);
    f.run(RUN).unwrap();
    f.run(RUN).unwrap();
    assert_eq!(f.uploads("codex-history"), 1);

    // An atomic replacement can carry an older modification time.
    let next = f.home.join("next.toml");
    fs::write(&next, "# another repository\n").unwrap();
    fs::File::open(&next)
        .unwrap()
        .set_modified(UNIX_EPOCH)
        .unwrap();
    fs::rename(next, f.config()).unwrap();
    for args in ["--scheduled --history", "--scheduled"] {
        assert_eq!(f.run(args).unwrap(), "");
    }
    f.run(RUN).unwrap();
    f.run(RUN).unwrap();
    for tag in BOTH {
        assert_eq!(f.uploads(tag), 2, "{tag}");
    }
}

#[test]
fn only_the_verified_run_waits_for_an_answer_about_a_lost_upload() {
    let f = Fixture::configured();
    f.run("--enroll").unwrap();
    let fail = f.home.join("fail-upload");
    fs::write(&fail, "private-stderr: permission denied at private-path").unwrap();
    let error = f.error(RUN);
    assert!(error.contains("transcripts upload: fnox failed"), "{error}");
    assert!(error.contains("(reported: permission denied)"), "{error}");
    assert!(!error.contains("private-") && !error.contains(f.home.to_str().unwrap()));
    assert!(f.has("upload-attempt") && !f.has("uploaded"));
    fs::remove_file(&fail).unwrap();

    // The listing fails until the stub has a snapshot file.
    for _ in 0..2 {
        let error = f.error(RUN);
        assert!(error.contains("Cannot confirm"));
        assert!(error.contains("list snapshots: fnox failed"), "{error}");
        assert!(f.has("upload-attempt") && !f.has("uploaded"));
    }
    assert_eq!(f.uploads("transcripts"), 1);
    f.remote(&["transcripts"]);
    let error = f.error(RUN);
    assert!(
        error.contains("list snapshot files: fnox failed"),
        "{error}"
    );
    assert!(f.has("upload-attempt") && !f.has("uploaded"));
    assert_eq!(f.uploads("transcripts"), 1);
    // A snapshot without the files is an answer.
    fs::write(f.home.join("listing"), "").unwrap();
    let report = f.run(RUN).unwrap();
    assert!(report.contains("left no complete snapshot"), "{report}");
    assert!(!f.has("upload-attempt") && f.has("uploaded"));
    assert_eq!(f.uploads("transcripts"), 2);

    // The older command retries at once and never asks the repository.
    fs::remove_file(f.dir.join("uploaded")).unwrap();
    fs::remove_file(f.home.join("queries")).unwrap();
    fs::write(&fail, "private-unknown").unwrap();
    let error = f.error("--scheduled");
    assert!(error.contains("transcripts upload: fnox failed"), "{error}");
    assert!(!error.contains("reported:") && !error.contains("private-"));
    fs::remove_file(fail).unwrap();
    f.run("--scheduled").unwrap();
    assert!(!f.has("upload-attempt") && !f.home.join("queries").exists());
    assert_eq!(f.uploads("transcripts"), 4);
}

#[test]
fn invalid_attempts_never_confirm_an_upload() {
    let f = Fixture::configured();
    f.run("--enroll").unwrap();
    f.remote(&["transcripts"]);
    fs::write(f.home.join("listing"), "").unwrap();
    f.run(RUN).unwrap();
    let attempt = f.dir.join("upload-attempt");
    for (uploads, record) in [(2, "[]"), (3, "junk")] {
        fs::remove_file(f.dir.join("uploaded")).unwrap();
        fs::write(&attempt, record).unwrap();
        let report = f.run(RUN).unwrap();
        assert!(report.contains("upload is invalid"), "{report}");
        assert_eq!(f.uploads("transcripts"), uploads);
    }
    fs::remove_file(f.dir.join("uploaded")).unwrap();
    symlink(f.config(), &attempt).unwrap();
    assert!(f.error(RUN).contains("unsafe path"));
    assert_eq!(f.uploads("transcripts"), 3);
}

/// Runs in the environment of `Fixture::invoke_test`.
#[test]
fn isolated_history_waiter() {
    let args = env::var("TRANSCRIPT_TEST_ARGS").unwrap_or_default();
    if !matches!(args.as_str(), "wait-older" | "wait-verified") {
        return;
    }
    let home = env::current_dir().unwrap();
    assert_eq!(
        home,
        fs::canonicalize(env::var_os("HOME").unwrap()).unwrap()
    );
    let mut job = Job::new(&home, true, args == "wait-verified");
    let dir = job.dir.clone();
    let lock = dir.join("history.lock");
    let mut writer = Some(Lock::at(lock, Duration::ZERO, |_| panic!("unexpected wait")).unwrap());
    job.collect_history(&home, Duration::from_secs(60), |_| {
        store(&dir, "history-uploaded", b"").unwrap();
        drop(writer.take().expect("writer should be holding the lock"));
    })
    .unwrap();
    assert!(writer.is_none());
    fs::write("waited", "").unwrap();
}

#[test]
fn a_waiting_history_run_reuses_the_receipt_of_the_run_before_it() {
    for args in ["wait-older", "wait-verified"] {
        let f = Fixture::configured();
        f.enable("enabled");
        f.history("thread_history_1.sqlite");
        f.enable("codex-history");
        let result = f.invoke_test(
            "transcripts::tests::scheduled::isolated_history_waiter",
            args,
        );
        assert!(result.status.success(), "{result:?}");
        assert!(f.home.join("waited").exists());
        assert!(!f.home.join("calls").exists(), "{args}");
    }
}
