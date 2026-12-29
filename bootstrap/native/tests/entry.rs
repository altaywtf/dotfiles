use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Output};
use std::{fs, io};

const CLI: &str = env!("CARGO_BIN_EXE_dotfiles");

fn platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("Darwin-arm64"),
        ("linux", "aarch64") => Some("Linux-aarch64"),
        ("linux", "x86_64") => Some("Linux-x86_64"),
        _ => None,
    }
}

#[test]
fn launcher_and_installed_task_marker_switch_together() -> io::Result<()> {
    let marker = Path::new("active");
    assert!(marker.try_exists()?);
    assert!(!marker.is_symlink());
    assert!(marker.is_file());
    let launcher = fs::read_to_string("../../dotfiles")?;
    assert_eq!(launcher, include_str!("../entry.sh"));
    Ok(())
}

fn checkout(home: &Path, launch: &str) -> io::Result<()> {
    fs::create_dir_all(home.join("repo/bootstrap/native"))?;
    fs::write(home.join("repo/dotfiles"), include_str!("../entry.sh"))?;
    fs::write(home.join("repo/bootstrap/native/launch.sh"), launch)?;
    fs::create_dir(home.join("bin"))?;
    for name in ["node", "pnpm", "cargo"] {
        symlink("forbidden", home.join("bin").join(name))?;
    }
    let trap = home.join("bin/forbidden");
    fs::write(
        &trap,
        "#!/bin/sh\necho \"$0\" >> \"$HOME/calls\"\nexit 99\n",
    )?;
    fs::set_permissions(trap, fs::Permissions::from_mode(0o755))
}

fn run(home: &Path, args: &[&str], code: i32) -> Output {
    let path = if home.join("bin/mise").exists() {
        format!("{}/bin:/usr/bin:/bin", home.display())
    } else {
        home.join("bin").display().to_string()
    };
    let out = Command::new("/bin/sh")
        .arg("repo/dotfiles")
        .args(args)
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("CLI", CLI)
        .env("MISE_OFFLINE", "1")
        .env("PATH", path)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
    assert!(!home.join("calls").exists());
    out
}

#[test]
fn help_needs_no_tools_and_prepare_only_verifies_the_cached_cli() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    checkout(&home, include_str!("../launch.sh"))?;
    for flag in ["-h", "--help"] {
        let out = run(&home, &[flag], 0);
        assert!(out.stdout.starts_with(b"Usage: ./dotfiles"));
        for name in ["agents doctor", "schedule", "transcripts", "hygiene"] {
            assert!(String::from_utf8_lossy(&out.stdout).contains(name));
        }
        assert!(out.stderr.is_empty());
        symlink("forbidden", home.join("bin/mise"))?;
        let with_mise = run(&home, &[flag], 0);
        assert_eq!(with_mise.stdout, out.stdout);
        assert!(with_mise.stderr.is_empty());
        fs::remove_file(home.join("bin/mise"))?;
        assert_eq!(fs::read_dir(&home)?.count(), 2);
        assert_eq!(fs::read_dir(home.join("repo"))?.count(), 2);
    }
    for (command, code) in [("prepare", 127), ("maintain", 127), ("check", 1)] {
        let failure = run(&home, &[command], code);
        assert!(String::from_utf8_lossy(&failure.stderr).contains("mise is required"));
    }

    let Some(platform) = platform() else {
        return Ok(());
    };
    let hash = hex::encode(Sha256::digest(fs::read(CLI)?));
    let repo = home.join("repo");
    fs::write(
        repo.join("bootstrap/native/release.sh"),
        include_str!("../release.sh"),
    )?;
    fs::create_dir(repo.join("bootstrap/native/src"))?;
    fs::write(repo.join("bootstrap/native/src/main.rs"), "released")?;
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.org"]);
    git(&[
        "config",
        &format!("url.file://{}.insteadOf", repo.display()),
        "https://github.com/altaywtf/dotfiles.git",
    ]);
    git(&["add", "."]);
    git(&["commit", "-qm", "release"]);
    git(&["tag", "v1.2.3"]);
    git(&["archive", "--output=../source.tar", "HEAD"]);
    let curl = home.join("bin/curl");
    fs::write(
        &curl,
        format!(
            "#!/bin/sh\nfor url do :; done\ntest \"$url\" = https://github.com/altaywtf/dotfiles/releases/download/v1.2.3/{platform}.pin || exit 99\necho '1.2.3 {} {hash}'\n",
            "0".repeat(64)
        ),
    )?;
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o755))?;
    let mise = home.join("bin/mise");
    fs::write(
        &mise,
        "#!/bin/sh\ncase \"$*\" in\n  '--no-config where http:dotfiles-native['*) dirname \"$CLI\";;\n  *) exit 99;;\nesac\n",
    )?;
    fs::set_permissions(mise, fs::Permissions::from_mode(0o755))?;
    // A failed first download must not publish even a syntactically valid pin.
    let download = fs::read_to_string(&curl)?;
    fs::write(&curl, format!("{download}exit 22\n"))?;
    let updates = home.join(".local/state/dotfiles/updates");
    let receipt = updates.join("software-update.json");
    let alert = updates.join("software-update-alert.json");
    let payload = home.join("payload");
    let args = [
        "software-update",
        "--",
        "/bin/sh",
        "-c",
        "echo ran >> payload",
    ];
    let failed_slot = || {
        let failure = run(&home, &args, 22);
        assert!(failure.stdout.is_empty());
        assert!(!payload.try_exists().unwrap());
    };
    failed_slot();
    assert!(!receipt.try_exists()?);
    assert!(!alert.try_exists()?);
    fs::create_dir_all(&updates)?;
    let previous = br#"{"state":"finished","exitCode":7}"#;
    let notified = br#"{"failing":true}"#;
    fs::write(&receipt, previous)?;
    fs::write(&alert, notified)?;
    failed_slot();
    assert_eq!(fs::read(&receipt)?, previous);
    assert_eq!(fs::read(&alert)?, notified);
    for revision in fs::read_dir(home.join(".cache/dotfiles/releases"))? {
        assert!(fs::read_dir(revision?.path())?.next().is_none());
    }
    fs::write(&curl, download)?;
    run(&home, &args, 0);
    assert_eq!(fs::read(&payload)?, b"ran\n");
    let retried: Value = serde_json::from_slice(&fs::read(&receipt)?)?;
    assert_eq!(retried["state"], "finished");
    assert_eq!(retried["exitCode"], 0);
    assert_eq!(retried["alert"], "not-configured");
    assert_eq!(fs::read(&alert)?, notified);
    let out = run(&home, &["prepare"], 0);
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
    fs::write(repo.join("README.md"), "documentation")?;
    git(&["add", "."]);
    git(&["commit", "-qm", "docs"]);
    git(&["tag", "native/v9.9.9"]);
    run(&home, &["prepare"], 0);
    let tests = repo.join("bootstrap/native/tests");
    fs::create_dir(&tests)?;
    fs::write(tests.join("entry.rs"), "integration test")?;
    git(&["add", "."]);
    git(&["commit", "-qm", "integration test"]);
    run(&home, &["prepare"], 0);

    // Extract inside an unrelated checkout. Neither its HEAD nor a cached
    // Git pin can identify this source archive.
    let archive = repo.join("archive");
    fs::create_dir_all(archive.join("repo"))?;
    assert!(
        Command::new("tar")
            .current_dir(archive.join("repo"))
            .args(["-xf", "../../../source.tar"])
            .status()?
            .success()
    );
    symlink(home.join("bin"), archive.join("bin"))?;
    symlink("forbidden", home.join("bin/git"))?;
    let marker = archive.join("repo/.release-tag");
    for tag in ["", "main", "v1.2.3/..", "v1.2.3\nv1.2.4"] {
        if !tag.is_empty() {
            fs::write(&marker, tag)?;
        }
        let failure = run(&archive, &["prepare"], 1);
        assert!(String::from_utf8_lossy(&failure.stderr).contains("invalid archive release tag"));
    }
    fs::write(&marker, "v1.2.3\n")?;
    run(&archive, &["prepare"], 0);
    fs::remove_file(&curl)?;
    symlink("forbidden", &curl)?;
    run(&archive, &["prepare"], 0);
    fs::write(
        archive.join("repo/dotfiles"),
        include_str!("../../../dotfiles"),
    )?;
    let usage = run(&archive, &["schedule", "invalid"], 2);
    assert!(String::from_utf8_lossy(&usage.stderr).contains("Usage: ./dotfiles schedule"));
    fs::write(archive.join("repo/dotfiles"), include_str!("../entry.sh"))?;
    let cached = archive.join(format!(".cache/dotfiles/releases/v1.2.3/{platform}.pin"));
    fs::write(
        &cached,
        fs::read_to_string(&cached)?.replace("1.2.3", "1.2.4"),
    )?;
    let failure = run(&archive, &["prepare"], 1);
    assert!(String::from_utf8_lossy(&failure.stderr).contains("does not match v1.2.3"));
    fs::remove_file(home.join("bin/git"))?;
    fs::remove_dir_all(archive)?;
    run(&home, &["prepare"], 0);
    let rejected = || {
        let failure = run(&home, &["prepare"], 1);
        assert!(String::from_utf8_lossy(&failure.stderr).contains("Unreleased bootstrap inputs"));
    };
    for path in [
        "dotfiles",
        "identity/sudo-age-askpass.sh",
        "bootstrap/native/Cargo.toml",
        "bootstrap/native/launch.sh",
        "bootstrap/native/src/main.rs",
        "bootstrap/native/src/tests/entry.rs",
        "bootstrap/native/tests.rs",
    ] {
        // Test changes in the same commit must not hide a production input.
        fs::write(tests.join("entry.rs"), path)?;
        let path = repo.join(path);
        fs::create_dir_all(path.parent().unwrap())?;
        let mut changed = fs::read(&path).unwrap_or_default();
        changed.extend_from_slice(b"\n# changed\n");
        fs::write(path, changed)?;
        git(&["add", "."]);
        git(&["commit", "-qm", "change input"]);
        rejected();
        git(&["revert", "--no-edit", "HEAD"]);
    }
    git(&[
        "mv",
        "bootstrap/native/src/main.rs",
        "bootstrap/native/tests",
    ]);
    git(&["commit", "-qm", "move source into tests"]);
    rejected();
    git(&["revert", "--no-edit", "HEAD"]);
    fs::write(repo.join(".release-tag"), "v1.2.3\n")?;
    fs::write(repo.join("bootstrap/native/Cargo.lock"), "changed")?;
    git(&["add", "."]);
    git(&["commit", "-qm", "unreleased"]);
    rejected();
    Ok(())
}

#[test]
fn schedule_retries_a_missing_release_pin_through_both_launchers() -> io::Result<()> {
    let Some(platform) = platform() else {
        return Ok(());
    };
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    // Keep launch.sh's normal cache path: a file:// base bypasses pin resolution.
    let launch = include_str!("../launch.sh")
        .replace("\"$base/", "\"file://$HOME/mirror/")
        .replace("'=https'", "'=file'");
    assert!(!launch.contains("$base/"));
    checkout(&home, &launch)?;
    let repo = home.join("repo");
    fs::write(repo.join(".release-tag"), "v1.2.3\n")?;
    fs::write(
        repo.join("bootstrap/native/release.sh"),
        include_str!("../release.sh"),
    )?;
    let mise = Command::new("/bin/sh")
        .args(["-c", "command -v mise"])
        .output()?;
    assert!(mise.status.success());
    symlink(
        String::from_utf8(mise.stdout).unwrap().trim(),
        home.join("bin/mise"),
    )?;
    for (name, reply) in [
        (
            "systemctl",
            "if test \"$4\" = NeedDaemonReload; then echo no; fi",
        ),
        ("loginctl", "echo yes"),
        ("launchctl", "echo 'state = waiting'"),
    ] {
        let path = home.join("bin").join(name);
        fs::write(
            &path,
            format!("#!/bin/sh\necho \"$0 $*\" >> \"$HOME/probes\"\n{reply}\n"),
        )?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    let mirror = home.join("mirror/v1.2.3");
    fs::create_dir_all(&mirror)?;
    let archive = mirror.join(format!("dotfiles-{platform}.tar.gz"));
    assert!(
        Command::new("tar")
            .env("COPYFILE_DISABLE", "1")
            .current_dir(Path::new(CLI).parent().unwrap())
            .args(["-czf"])
            .arg(&archive)
            .arg("dotfiles")
            .status()?
            .success()
    );
    let pin = format!(
        "1.2.3 {} {}\n",
        hex::encode(Sha256::digest(fs::read(&archive)?)),
        hex::encode(Sha256::digest(fs::read(CLI)?))
    );
    let published = mirror.join(format!("{platform}.pin"));
    let cache = home.join(".cache/dotfiles/releases/v1.2.3");
    let probes = home.join("probes");
    let mut baseline = None;
    for (i, entry) in [
        include_str!("../../../dotfiles"),
        include_str!("../entry.sh"),
    ]
    .iter()
    .enumerate()
    {
        fs::write(repo.join("dotfiles"), entry)?;
        let args = ["schedule", "status"];
        let miss = run(&home, &args, 37);
        assert!(miss.stdout.is_empty());
        assert!(String::from_utf8_lossy(&miss.stderr).contains(&format!("{platform}.pin")));
        assert!(fs::read_dir(&cache)?.next().is_none());
        assert!(!probes.try_exists()?);
        fs::write(&published, &pin)?;
        let retry = run(&home, &args, 0);
        assert_eq!(
            fs::read_to_string(cache.join(format!("{platform}.pin")))?,
            pin
        );
        let calls = fs::read(&probes)?;
        assert!(!calls.is_empty());
        fs::remove_file(&probes)?;
        fs::remove_file(&published)?;
        let cached = run(&home, &args, 0);
        assert_eq!(cached.stdout, retry.stdout);
        assert_eq!(fs::read(&probes)?, calls);
        fs::remove_file(&probes)?;
        let observed = (miss, retry.stdout, calls);
        if let Some(previous) = &baseline {
            assert_eq!(&observed, previous);
        } else {
            baseline = Some(observed);
        }
        fs::rename(&cache, home.join(format!("cache-{i}")))?;
    }
    Ok(())
}

#[test]
fn check_profile_rejects_missing_mismatched_and_invalid_selections() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    checkout(&home, "exec \"$CLI\" \"$@\"\n")?;
    symlink("forbidden", home.join("bin/mise"))?;
    let marker = home.join(".config/dotfiles/profile");
    let saved = || -> io::Result<_> {
        if !marker.try_exists()? {
            return Ok(None);
        }
        let metadata = fs::metadata(&marker)?;
        Ok(Some((
            fs::read(&marker)?,
            metadata.ino(),
            metadata.modified()?,
        )))
    };
    let reject = |name: &str, code, message: &str| -> io::Result<()> {
        let before = saved()?;
        let out = run(&home, &["check", "--profile", name], code);
        assert!(out.stdout.is_empty());
        assert_eq!(String::from_utf8_lossy(&out.stderr).trim(), message);
        assert_eq!(saved()?, before);
        assert!(!marker.with_file_name("profile.pending").try_exists()?);
        assert!(!home.join(".dotfiles-profile.lock").try_exists()?);
        Ok(())
    };
    let mismatch = "Expected a matching installed profile";
    reject("base", 3, mismatch)?;
    fs::create_dir_all(marker.parent().unwrap())?;
    fs::write(&marker, "base personal\n")?;
    reject("base", 3, mismatch)?;
    reject("devbox personal", 3, mismatch)?;
    for name in ["", "unknown", "base --personal", "base --switch-profile"] {
        reject(name, 2, "Invalid profile")?;
    }
    Ok(())
}

#[test]
fn profile_flags_and_identity_json_survive_dispatch() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    checkout(&home, "exec \"$CLI\" \"$@\"\n")?;
    symlink("forbidden", home.join("bin/mise"))?;
    for args in [
        &["prepare", "base"][..],
        &["maintain", "--personal"],
        &["diff", "base", "--switch-profile"],
        &["check", "--agent-source", "dir"],
        &["apply", "--agent-source", ""],
        &["apply", "--agent-source", "--personal"],
        &["--personal", "apply", "base", "--personal"],
        &["--managed", "check", "devbox", "--personal"],
        &["--agent-source", "apply", "base"],
    ] {
        assert!(run(&home, args, 2).stdout.is_empty());
    }
    let check = run(&home, &["check", "base", "--personal"], 3);
    assert_eq!(run(&home, &["--personal", "check", "base"], 3), check);
    fs::write(
        home.join("my input.toml"),
        "[principal]\nname='Example'\nemail='example@example.org'\n",
    )?;
    for (file, code, status) in [
        ("missing", 1, "failed"),
        ("my input.toml", 0, "initialized"),
    ] {
        let out = run(&home, &["identity", "init", "--from", file, "--json"], code);
        assert!(out.stderr.is_empty());
        let report: Value = serde_json::from_slice(&out.stdout)?;
        assert_eq!(report["status"], status);
        if code == 0 {
            assert_eq!(
                report["manifest"],
                json!(home.join(".config/dotfiles/identity.toml"))
            );
            assert_eq!(report["completed"], json!(["manifest.create"]));
        } else {
            assert_eq!(report["completed"], json!([]));
            assert!(report["error"].is_string());
        }
    }
    Ok(())
}

#[test]
fn maintenance_dispatch_needs_no_checkout_packages() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    checkout(&home, "PATH=\"$HOME/bin\" exec \"$CLI\" \"$@\"\n")?;
    symlink("forbidden", home.join("bin/mise"))?;
    for args in [
        &["transcripts", "--scheduled"][..],
        &["transcripts", "--scheduled", "--history"],
    ] {
        assert!(run(&home, args, 0).stderr.is_empty());
    }
    assert!(!home.join(".local/state/dotfiles/transcripts").exists());
    assert!(
        run(&home, &["schedule", "invalid"], 2)
            .stderr
            .starts_with(b"Usage:")
    );
    let report = run(&home, &["agents", "doctor", "--json"], 3);
    assert!(report.stderr.is_empty());
    let error: Value = serde_json::from_slice(&report.stdout)?;
    assert_eq!(error["failed"], 1);
    fs::create_dir_all(home.join(".config/dotfiles"))?;
    fs::write(home.join(".config/dotfiles/profile"), "base\n")?;
    fs::create_dir(home.join("repo/agents"))?;
    fs::write(
        home.join("repo/agents/layers.json"),
        r#"{"base":{},"workstation":{},"devbox":{},"personal":{}}"#,
    )?;
    let report = run(&home, &["agents", "doctor", "--json"], 0);
    let result: Value = serde_json::from_slice(&report.stdout)?;
    assert_eq!(result["profile"], "base");
    assert_eq!(result["failed"], 0);
    assert_eq!(result["unverified"], 2);
    Ok(())
}

#[test]
fn scheduled_launcher_preserves_child_arguments_and_records_its_status() -> io::Result<()> {
    let tmp = tempfile::Builder::new()
        .prefix("scheduled user ")
        .tempdir()?;
    let home = tmp.path().canonicalize()?;
    checkout(&home, "exec \"$CLI\" \"$@\"\n")?;
    symlink("forbidden", home.join("bin/mise"))?;
    let task = home.join("installed task");
    fs::write(
        &task,
        "#!/bin/sh\nprintf '%s\\0' \"$PWD\" \"$HOME\" \"$@\" > \"$HOME/args\"\nexit 23\n",
    )?;
    fs::set_permissions(task, fs::Permissions::from_mode(0o755))?;
    run(
        &home,
        &[
            "software-update",
            "--",
            "./installed task",
            "",
            "two words",
            "$HOME",
            "--",
        ],
        23,
    );
    assert_eq!(
        fs::read(home.join("args"))?,
        format!("{0}\0{0}\0\0two words\0$HOME\0--\0", home.display()).as_bytes()
    );
    let receipt: Value = serde_json::from_slice(&fs::read(
        home.join(".local/state/dotfiles/updates/software-update.json"),
    )?)?;
    assert_eq!(receipt["exitCode"], 23);
    assert_eq!(receipt["state"], "finished");
    Ok(())
}

#[test]
fn checkout_commands_resolve_source_arguments_and_preserve_supervised_cwd() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    checkout(&home, "pwd -P\nprintf '%s\\n' \"$@\"\nexit 41\n")?;
    symlink("forbidden", home.join("bin/mise"))?;
    let cwd = home.display();
    let schedule = run(&home, &["schedule", "run"], 41);
    assert_eq!(
        schedule.stdout,
        format!("{cwd}/repo\nschedule\nrun\n").as_bytes()
    );
    for source in ["private files", "apply", "~/private", "~", "/absolute"] {
        let expected = if source.starts_with(['~', '/']) {
            source.to_owned()
        } else {
            format!("{cwd}/{source}")
        };
        for args in [
            ["--agent-source", source, "--personal", "apply", "base"],
            ["apply", "--agent-source", source, "--personal", "base"],
        ] {
            let out = run(&home, &args, 41);
            assert_eq!(
                out.stdout,
                format!("{cwd}/repo\napply\n--agent-source\n{expected}\n--personal\nbase\n")
                    .as_bytes()
            );
        }
    }
    let out = run(&home, &["software-update", "--", "./task", "one two"], 41);
    assert_eq!(
        out.stdout,
        format!("{cwd}\nsoftware-update\n--\n./task\none two\n").as_bytes()
    );
    Ok(())
}
