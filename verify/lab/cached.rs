//! A scheduler can keep the old command strings across a checkout advance.
use super::*;

fn cached_commands(lab: &Lab) -> Result<toml::Table> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let origin = lab.home.join("origin");
    link_tool(&lab.home.join("bin"), "chezmoi")?;
    let native = origin.join("bootstrap/native");
    fs::create_dir_all(&native)?;
    fs::write(native.join("active"), "")?;
    fs::write(origin.join("mise.toml"), "")?;
    let launcher = origin.join("dotfiles");
    fs::copy(root.join("bootstrap/native/entry.sh"), &launcher)?;
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700))?;
    script(&native.join("launch.sh"), r#"exec candidate "$@""#)?;
    let config_dir = origin.join("chezmoi/private_dot_config");
    fs::create_dir_all(&config_dir)?;
    fs::copy(
        root.join("chezmoi/private_dot_config/topgrade.toml.tmpl"),
        config_dir.join("topgrade.toml.tmpl"),
    )?;
    lab.git(&["init", "-b", "main"])?;
    lab.git(&["add", "."])?;
    lab.git(&["commit", "-m", "native scheduled commands"])?;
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
    for (name, args) in [
        ("Managed dotfiles", "converge"),
        ("Codex history", "transcripts --history --scheduled"),
        ("Transcript archive", "transcripts --scheduled"),
        ("Host hygiene", "hygiene --apply --scheduled"),
    ] {
        assert_eq!(
            commands[name].as_str().unwrap(),
            format!("\"{}/dotfiles\" {args}", lab.checkout.display())
        );
    }
    Ok(commands)
}

#[test]
#[ignore = "requires restic, recall and chezmoi on a disposable non-root account"]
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
    script(
        &native.join("launch.sh"),
        r#"
if test "$1" = maintain; then
    if test -f "$HOME/maintenance-offline"; then exit 23; fi
    exit 0
fi
printf '%s\n' "$*" >> "$HOME/advanced-jobs"
exec candidate "$@""#,
    )?;
    lab.git(&["add", "."])?;
    lab.git(&["commit", "-m", "advance native launcher"])?;
    lab.git(&["branch", "verified"])?;
    fs::write(lab.home.join("maintenance-offline"), "")?;
    invoke("Managed dotfiles", 23)?;
    assert_eq!(
        fs::read(lab.checkout.join("bootstrap/native/launch.sh"))?,
        fs::read(native.join("launch.sh"))?
    );
    assert!(!lab.checkout.join(".git/dotfiles-converge.lock").exists());
    // Reuse the exact cached commands before maintenance gets another chance.
    backup()?;
    assert_eq!(
        fs::read_to_string(lab.home.join("advanced-jobs"))?,
        "transcripts --history --scheduled\ntranscripts --scheduled\n"
    );
    let current = lab.snapshots()?;
    assert_eq!(current.len(), 4);
    assert!(previous.iter().all(|s| current.contains(s)));
    lab.job(&["--health"], 0)?;
    fs::remove_file(lab.home.join("maintenance-offline"))?;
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
