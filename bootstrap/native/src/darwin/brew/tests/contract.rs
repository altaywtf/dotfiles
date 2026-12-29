use super::*;

fn checkout() -> io::Result<tempfile::TempDir> {
    let dir = fixture()?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../homebrew");
    let dest = dir.path().join("homebrew");
    fs::create_dir(&dest)?;
    for name in [
        "Brewfile",
        "Brewfile.desktop",
        "Brewfile.devbox",
        "Brewfile.workstation",
        "Brewfile.personal",
        "Brewfile.personal-workstation",
    ] {
        fs::copy(source.join(name), dest.join(name))?;
    }
    fs::create_dir_all(dir.path().join(".config/dotfiles"))?;
    Ok(dir)
}

#[test]
fn profile_taps_and_installs_follow_the_selected_layers() -> io::Result<()> {
    let temp = checkout()?;
    let root = temp.path().canonicalize()?;
    let private = root.join("private-file");
    fs::write(&private, "fixture")?;
    fs::set_permissions(&private, fs::Permissions::from_mode(0o600))?;
    let personal = fs::read_to_string(root.join("homebrew/Brewfile.personal"))?;
    let taps: Vec<_> = personal
        .lines()
        .filter_map(|line| {
            line.strip_prefix("tap \"")?
                .split_once('"')
                .map(|(tap, _)| tap)
        })
        .collect();
    let workstation = fs::read_to_string(root.join("homebrew/Brewfile.personal-workstation"))?;
    let slopwake_tap = workstation
        .lines()
        .find_map(|line| line.strip_prefix("cask \"")?.strip_suffix("/slopwake\""))
        .expect("personal workstation must declare slopwake");
    assert!(taps.contains(&slopwake_tap));
    for (profile, role, personal) in [
        ("devbox", "devbox", false),
        ("workstation", "workstation", false),
        ("devbox personal", "devbox", true),
        ("workstation personal", "workstation", true),
    ] {
        let calls = fixture_run(&root, "apply", &[("PROFILE", profile)])?;
        for tap in &taps {
            assert_eq!(
                calls.contains(&format!("trust --tap {tap}|")),
                personal,
                "{profile}: {calls}"
            );
        }
        let mut layers = vec![
            "Brewfile".into(),
            "Brewfile.desktop".into(),
            format!("Brewfile.{role}"),
        ];
        if personal {
            layers.push("Brewfile.personal".into());
            if role == "workstation" {
                layers.push("Brewfile.personal-workstation".into());
            }
        }
        let expected: Vec<_> = layers
            .iter()
            .map(|name| format!("bundle --file ROOT/homebrew/{name}|{profile}||"))
            .collect();
        assert_eq!(
            calls
                .lines()
                .filter(|s| s.starts_with("bundle"))
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(private.metadata()?.mode() & 0o777, 0o600);
        assert_eq!(fs::read_to_string(&private)?, "fixture");
    }
    Ok(())
}

#[test]
fn maintenance_checks_every_layer_and_stops_on_install_failure() -> io::Result<()> {
    let temp = checkout()?;
    let root = temp.path().canonicalize()?;
    let run = |vars: &[(&str, &str)]| fixture_run(&root, "maintain", vars);
    let present = run(&[("PROFILE", "devbox personal")])?;
    assert_eq!(present.lines().count(), 4);
    assert!(
        present
            .lines()
            .all(|line| line.starts_with("bundle check --no-upgrade --file ")
                && line.ends_with("|devbox personal|1|"))
    );
    let missing = run(&[("PROFILE", "devbox"), ("CHECK_EXIT", "1")])?;
    assert_eq!(missing.matches("bundle check --no-upgrade").count(), 3);
    assert_eq!(missing.matches("bundle --no-upgrade --file").count(), 3);
    assert!(!missing.contains("cleanup"));
    let failed = run(&[
        ("PROFILE", "devbox personal"),
        ("CHECK_EXIT", "1"),
        ("INSTALL_EXIT", "19"),
        ("FAIL_CODE", "1"),
        ("FAIL_MESSAGE", "exit status: 19"),
    ])?;
    assert_eq!(failed.matches("bundle --no-upgrade --file").count(), 1);
    Ok(())
}

#[test]
fn cleanup_uses_only_the_recorded_profile_and_safe_local_file() -> io::Result<()> {
    let temp = checkout()?;
    let root = temp.path().canonicalize()?;
    fs::write(root.join(".config/dotfiles/profile"), "devbox\n")?;
    let local = root.join("custom Brewfile");
    let options = [
        ("PROFILE", "devbox"),
        ("DOTFILES_BREWFILE_LOCAL", local.to_str().unwrap()),
    ];
    let cleanup = || -> io::Result<String> {
        let calls = fixture_run(&root, "cleanup", &options)?;
        assert_eq!(
            calls
                .matches("bundle cleanup --force --file ROOT/Brewfile.composed.")
                .count(),
            1
        );
        assert!(!fs::read_dir(&root)?.any(|file| {
            file.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("Brewfile.composed.")
        }));
        let contents = fs::read_to_string(root.join("contract"))?;
        assert!(!contents.contains("brew \"asc\""));
        assert!(contents.contains("brew \"tailscale\""));
        Ok(contents)
    };
    assert!(!cleanup()?.contains("local-tool"));
    assert!(
        fixture_run(
            &root,
            "cleanup",
            &[("PROFILE", "workstation"), ("FAIL_CODE", "3")]
        )?
        .is_empty()
    );
    fs::write(&local, "brew \"local-tool\"\ncask \"local-app\"")?;
    for mode in [0o600, 0o644] {
        fs::set_permissions(&local, fs::Permissions::from_mode(mode))?;
        let calls = fixture_run(&root, "apply", &options)?;
        assert_eq!(calls.matches("bundle --file").count(), 4);
        assert!(calls.ends_with("bundle --file ROOT/custom Brewfile|devbox||\n"));
    }
    let maintained = fixture_run(&root, "maintain", &options)?;
    assert_eq!(maintained.matches("bundle check").count(), 4);
    assert!(
        maintained.ends_with("bundle check --no-upgrade --file ROOT/custom Brewfile|devbox|1|\n")
    );
    assert!(cleanup()?.ends_with("brew \"local-tool\"\ncask \"local-app\"\n"));
    fs::set_permissions(&local, fs::Permissions::from_mode(0o666))?;
    let link = root.join("linked");
    std::os::unix::fs::symlink(&local, &link)?;
    for file in [&local, &link, &root] {
        if file == link.as_path() {
            fs::set_permissions(&local, fs::Permissions::from_mode(0o600))?;
        }
        let calls = fixture_run(
            &root,
            "apply",
            &[
                ("PROFILE", "devbox"),
                ("DOTFILES_BREWFILE_LOCAL", file.to_str().unwrap()),
                ("FAIL_CODE", "1"),
                ("FAIL_MESSAGE", "Invalid local Brewfile"),
            ],
        )?;
        assert!(calls.is_empty());
    }
    Ok(())
}

#[test]
fn external_commands_match_declarations_and_use_separate_skip_variables() -> io::Result<()> {
    let temp = checkout()?;
    let root = temp.path().canonicalize()?;
    let tool = root.join("managed tool");
    fs::write(
        &tool,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> arguments\nexit \"${TOOL_EXIT:-0}\"\n",
    )?;
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755))?;
    let plist = root.join("external.plist");
    let command = |kind: &str, name: &str, args: &[&str]| {
        let args = args
            .iter()
            .map(|arg| format!("<string>{arg}</string>"))
            .collect::<String>();
        format!(
            r#"<dict><key>validator</key><string>command</string>
<key>packageType</key><string>{kind}</string><key>name</key><string>{name}</string>
<key>path</key><string>{}</string><key>arguments</key><array>{args}</array></dict>"#,
            tool.display()
        )
    };
    let write = |entries: &[String]| {
        fs::write(
            &plist,
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>version</key><integer>1</integer>
<key>capabilities</key><array>{}</array></dict></plist>"#,
                entries.join("")
            ),
        )
    };
    let run = |profile: &str, opts: &[(&str, &str)]| {
        let mut vars = vec![
            ("PROFILE", profile),
            ("DOTFILES_EXTERNAL_HOMEBREW_FILE", plist.to_str().unwrap()),
        ];
        vars.extend_from_slice(opts);
        fs::write(root.join("skips"), "")?;
        fixture_run(&root, "apply", &vars)
    };
    let git = command("brew", "git", &["--label=hello | dünya", " spaced value "]);
    write(&[
        git.clone(),
        command("cask", "google-chrome", &["--version"]),
    ])?;
    run("workstation", &[])?;
    assert_eq!(
        fs::read_to_string(root.join("skips"))?,
        "git|google-chrome\n".repeat(3)
    );
    assert_eq!(
        fs::read_to_string(root.join("arguments"))?,
        "--label=hello | dünya\n spaced value \n--version\n"
    );
    let reject = |profile: &str| -> io::Result<()> {
        let calls = run(profile, &[("FAIL_CODE", "1")])?;
        assert!(!calls.contains("trust") && !calls.contains("bundle --file"));
        Ok(())
    };
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o777))?;
    reject("workstation")?;
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755))?;
    assert!(!run("workstation", &[("FAIL_CODE", "1"), ("TOOL_EXIT", "23")])?.contains("trust"));
    write(&[git.clone(), command("brew", "git", &["--help"])])?;
    reject("workstation")?;
    write(&[command("brew", "git", &["one", "two", "three", "four"])])?;
    reject("workstation")?;
    write(&[command("brew", "not-declared", &["--version"])])?;
    reject("workstation")?;
    let local = root.join("Brewfile.local");
    fs::write(&local, "brew \"not-declared\"\n")?;
    run("workstation", &[])?;
    assert_eq!(
        fs::read_to_string(root.join("skips"))?,
        "not-declared|\n".repeat(4)
    );
    fs::set_permissions(&local, fs::Permissions::from_mode(0o666))?;
    reject("workstation")?;
    fs::set_permissions(&local, fs::Permissions::from_mode(0o600))?;
    for name in ["basecamp/tap/hey", "example/tap/managed-tool"] {
        write(&[command("cask", name, &["version"])])?;
        reject("workstation")?;
    }
    fs::write(&local, "cask \"example/tap/managed-tool\"\n")?;
    for profile in ["workstation", "devbox"] {
        run(profile, &[])?;
        assert_eq!(
            fs::read_to_string(root.join("skips"))?,
            "|example/tap/managed-tool\n".repeat(4)
        );
    }
    write(&[git])?;
    for key in ["BREW", "CASK", "MAS", "TAP"] {
        let skip = format!("HOMEBREW_BUNDLE_{key}_SKIP");
        assert!(run("workstation", &[(&skip, "git"), ("FAIL_CODE", "1")])?.is_empty());
    }
    Ok(())
}
