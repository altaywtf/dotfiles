//! Transitional only: retire with the installed Node wrappers and legacy template.
use super::*;

fn cached_commands(lab: &Lab) -> Result<toml::Table> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let origin = lab.home.join("origin");
    link_tool(&lab.home.join("bin"), "node")?;
    link_tool(&lab.home.join("bin"), "chezmoi")?;
    // Only the pre-advance implementation needs the checkout's Effect packages.
    symlink(
        root.join("node_modules").canonicalize()?,
        lab.home.join("node_modules"),
    )?;
    for file in [
        "package.json",
        "lib/command.ts",
        "lib/diagnostics.ts",
        "lib/lock.ts",
        "lib/program.ts",
        "maintenance/installed-task.ts",
        "maintenance/converge.ts",
        "maintenance/converge-legacy.ts",
        "maintenance/transcripts.ts",
        "maintenance/transcripts-legacy.ts",
        "maintenance/transcript-history.ts",
    ] {
        let dest = origin.join(file);
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::copy(root.join(file), dest)?;
    }
    let config_dir = origin.join("chezmoi/private_dot_config");
    fs::create_dir_all(&config_dir)?;
    fs::write(
        config_dir.join("topgrade.toml.tmpl"),
        include_str!("legacy-topgrade.toml.tmpl"),
    )?;
    lab.git(&["init", "-b", "main"])?;
    lab.git(&["add", "."])?;
    lab.git(&["commit", "-m", "legacy scheduled commands"])?;
    lab.git(&["clone", ".", "../checkout"])?;
    let rendered = run(
        lab.command("chezmoi")
            .arg("--source")
            .arg(lab.checkout.join("chezmoi"))
            .arg("--destination")
            .arg(&lab.home)
            .args(["--override-data", r#"{"temporarySource":false}"#, "cat"])
            .arg(lab.home.join(".config/topgrade.toml")),
        0,
    )?;
    let mut config: toml::Table = rendered.parse()?;
    let commands = config
        .remove("commands")
        .unwrap()
        .try_into::<toml::Table>()?;
    for name in ["Managed dotfiles", "Codex history", "Transcript archive"] {
        assert!(commands[name].as_str().unwrap().starts_with("node "));
    }
    Ok(commands)
}

#[test]
#[ignore = "transitional: requires the installed Node wrappers, Effect dependencies and chezmoi"]
fn cached_jobs_back_up_history_and_archive_after_failed_maintenance() -> Result<()> {
    assert!(!rustix::process::getuid().is_root());
    let tmp = tempfile::Builder::new()
        .prefix("scheduled jobs ")
        .tempdir()?;
    let lab = Lab::prepare(tmp.path().canonicalize()?)?;
    let (db, rollout) = seed(&lab)?;
    let commands = cached_commands(&lab)?;
    let invoke = |name: &str, code| {
        run(
            lab.command("/bin/sh")
                .args(["-c", commands[name].as_str().unwrap()]),
            code,
        )
    };
    let backup = || -> Result<()> {
        invoke("Codex history", 0)?;
        invoke("Transcript archive", 0)?;
        Ok(())
    };
    fs::write(lab.state.join("enabled"), "")?;
    backup()?;
    let previous = lab.snapshots()?;
    assert_eq!(previous.len(), 2);
    let archives = lab.state.join("recall");
    for path in [
        archives.join("recall-000001.jsonl"),
        lab.state.join("history-uploaded"),
    ] {
        fs::File::open(path)?.set_modified(SystemTime::UNIX_EPOCH)?;
    }
    append_reply(&rollout)?;
    db.execute_batch("INSERT INTO thread_items VALUES ('one','after');")?;
    let origin = lab.home.join("origin");
    let native = origin.join("bootstrap/native");
    fs::create_dir_all(&native)?;
    fs::write(native.join("active"), "")?;
    fs::write(origin.join("mise.toml"), "")?;
    let launcher = origin.join("dotfiles");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("entry.sh"),
        &launcher,
    )?;
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700))?;
    script(
        &native.join("launch.sh"),
        r#"
if test "$1" = maintain; then
    if test -f "$HOME/offline"; then exit 23; fi
    exit 0
fi
exec candidate "$@""#,
    )?;
    // A fallback to the old implementation must not make the retry look green.
    lab.git(&[
        "rm",
        "maintenance/transcripts-legacy.ts",
        "maintenance/converge-legacy.ts",
    ])?;
    lab.git(&["add", "."])?;
    lab.git(&["commit", "-m", "activate candidate"])?;
    lab.git(&["branch", "verified"])?;
    fs::write(lab.home.join("offline"), "")?;
    invoke("Managed dotfiles", 23)?;
    assert!(lab.checkout.join("bootstrap/native/active").is_file());
    fs::remove_file(lab.home.join("node_modules"))?;
    fs::remove_file(lab.home.join("offline"))?;
    // Reuse the exact cached commands before maintenance gets another chance.
    backup()?;
    let current = lab.snapshots()?;
    assert_eq!(current.len(), 4);
    assert!(previous.iter().all(|s| current.contains(s)));
    lab.job(&["--health"], 0)?;
    assert!(invoke("Managed dotfiles", 0)?.contains("converged"));
    backup()?;
    assert_eq!(lab.snapshots()?, current);
    let staging = lab.state.join("history-staging");
    for snapshot in current {
        let prior = previous.contains(&snapshot);
        if snapshot.tags == ["codex-history"] {
            let dir = lab.restore(&snapshot, &[staging.join(HISTORY), staging.join(PROJECTS)])?;
            let rows: &[&str] = if prior {
                &["before"]
            } else {
                &["before", "after"]
            };
            verify_history(&dir.join("history-staging"), rows)?;
        } else {
            assert_eq!(snapshot.tags, ["transcripts"]);
            let dir = lab.restore(&snapshot, std::slice::from_ref(&archives))?;
            let file = dir.join(if prior {
                "recall/recall-000001.jsonl"
            } else {
                "recall/recall-000002.jsonl"
            });
            run(lab.command("recall").arg("verify").arg(&file), 0)?;
            let text = fs::read_to_string(file)?;
            assert!(text.contains("first prompt"));
            assert_eq!(text.contains("second reply"), !prior);
        }
    }
    Ok(())
}
