use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

fn private_file(path: &Path, text: &str) {
    fs::File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

fn inspect(home: &Path, code: i32) -> String {
    invoke(home, &["profile"], code)
}

fn invoke(home: &Path, args: &[&str], code: i32) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
        .args(args)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "")
        .current_dir(home)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(code), "{result:?}");
    if code == 0 {
        assert!(result.stderr.is_empty());
        String::from_utf8(result.stdout).unwrap()
    } else {
        assert!(result.stdout.is_empty());
        String::from_utf8(result.stderr).unwrap()
    }
}

#[test]
fn reads_only_private_regular_markers() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = home.join(".config/dotfiles");
    let marker = dir.join("profile");
    assert!(inspect(home, 3).contains("no recorded profile"));
    assert!(!dir.exists());
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .unwrap();
    private_file(&marker, "base managed\n");
    assert!(inspect(home, 3).contains("corrupt"));
    fs::write(&marker, "devbox personal\r\n").unwrap();
    assert_eq!(inspect(home, 0), "devbox personal\n");
    let other = home.join("other");
    fs::hard_link(&marker, &other).unwrap();
    assert!(inspect(home, 3).contains("unsafe"));
    fs::remove_file(&marker).unwrap();
    symlink(&other, &marker).unwrap();
    assert!(inspect(home, 3).contains("unsafe"));
    fs::remove_file(&marker).unwrap();
    fs::rename(other, &marker).unwrap();
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o666)).unwrap();
    assert!(inspect(home, 3).contains("unsafe"));
}

#[test]
fn unsafe_profile_state_stops_before_any_installer_command() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = home.join(".config/dotfiles");
    let marker = dir.join("profile");
    let pending = dir.join("profile.pending");
    fs::create_dir_all(&dir).unwrap();
    private_file(&marker, "devbox personal\n");
    let refuse = |reason: &str| {
        let message = invoke(home, &["apply", "base", "--switch-profile"], 3);
        assert!(message.contains(reason), "{message}");
        assert!(!message.contains("chmod 600"));
        assert!(!home.join(".dotfiles-profile.lock").exists());
        assert!(!pending.exists());
    };
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
    refuse("unsafe");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o666)).unwrap();
    refuse("unsafe");
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&marker, "invalid\n").unwrap();
    refuse("corrupt");
    fs::remove_file(&marker).unwrap();
    symlink("missing", &marker).unwrap();
    refuse("unsafe");
    fs::remove_file(&marker).unwrap();
    private_file(&marker, "devbox personal\n");
    symlink("missing", &pending).unwrap();
    refuse("unsafe");
    assert_eq!(fs::read_link(&pending).unwrap(), Path::new("missing"));
    assert_eq!(fs::read(marker).unwrap(), b"devbox personal\n");
}

#[test]
fn unfinished_switch_blocks_both_sides_of_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = home.join(".config/dotfiles");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .unwrap();
    let pending = dir.join("profile.pending");
    let marker = dir.join("profile");
    private_file(&pending, r#"{"from":"base","to":"devbox personal"}"#);
    private_file(&marker, "base");
    for name in ["base", "devbox personal"] {
        fs::write(&marker, name).unwrap();
        assert!(inspect(home, 3).contains("./dotfiles apply devbox --personal --switch-profile"));
        for args in [
            &["plan", "maintain"][..],
            &["plan", "diff"],
            &["plan", "apply", "devbox", "--personal"],
            &["plan", "apply", "base", "--switch-profile"],
            &[
                "plan",
                "apply",
                "devbox",
                "--personal",
                "--switch-profile",
                "--agent-source",
                "src",
            ],
        ] {
            assert!(invoke(home, args, 3).contains("switch pending"));
        }
        let plan = invoke(
            home,
            &["plan", "apply", "devbox", "--personal", "--switch-profile"],
            0,
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&plan).unwrap(),
            serde_json::json!({
                "target":"devbox personal","mise_env":"devbox,personal","change":{"from":"base","to":"devbox personal"}
            })
        );
        assert_eq!(fs::read_to_string(&marker).unwrap(), name);
        assert!(pending.exists());
    }
    fs::write(&marker, "workstation").unwrap();
    assert!(inspect(home, 3).contains("inconsistent"));
    fs::write(&pending, r#"{"from":"workstation","to":"agent"}"#).unwrap();
    assert!(inspect(home, 3).contains("inconsistent"));
    fs::remove_file(pending).unwrap();
    assert_eq!(inspect(home, 0), "workstation\n");
}

#[test]
fn preview_and_apply_plan_without_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    assert!(invoke(home, &["plan", "maintain"], 2).contains("installed profile"));
    for args in [
        &["plan", "apply", "base", "--managed"][..],
        &["plan", "apply", "agent", "--personal"],
        &["plan", "apply", "--switch-profile"],
        &["plan", "apply", "--personal"],
        &["plan", "apply", "devbox", "--personal", "--managed"],
        &["plan", "check", "devbox", "--switch-profile"],
    ] {
        invoke(home, args, 2);
    }
    assert!(invoke(home, &["plan", "apply"], 0).contains("\"target\":\"base\""));
    assert!(!home.join(".config").exists());
    let dir = home.join(".config/dotfiles");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .unwrap();
    private_file(&dir.join("profile"), "base\n");
    assert!(invoke(home, &["plan", "apply", "devbox"], 2).contains("--switch-profile"));
    assert!(
        invoke(home, &["plan", "apply", "agent", "--switch-profile"], 2)
            .contains("separate account")
    );
    for action in ["diff", "check"] {
        let plan = invoke(home, &["plan", action, "devbox", "--personal"], 0);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&plan).unwrap(),
            serde_json::json!({
                "target":"devbox personal","mise_env":"devbox,personal","change":{"from":"base","to":"devbox personal"}
            })
        );
    }
    invoke(
        home,
        &["plan", "check", "workstation"],
        if cfg!(target_os = "macos") { 0 } else { 2 },
    );
    invoke(
        home,
        &["plan", "check", "devbox", "--managed"],
        if cfg!(target_os = "linux") { 0 } else { 2 },
    );
    assert_eq!(inspect(home, 0), "base\n");
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
}

#[test]
fn reject_unknown_selections_and_pending_agent_transitions() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = home.join(".config/dotfiles");
    fs::create_dir_all(&dir).unwrap();
    let marker = dir.join("profile");
    for invalid in [
        "constructor",
        "__proto__",
        "agent personal",
        "base managed",
        "devbox managed personal",
        "base  personal",
        " base",
        "devbox\n",
        "personal-devbox",
    ] {
        assert!(serde_json::from_value::<dotfiles::Selection>(invalid.into()).is_err());
        fs::write(&marker, format!("{invalid}\n")).unwrap();
        assert!(inspect(home, 3).contains("corrupt"));
    }
    for (from, to) in [("agent", "base"), ("base", "agent")] {
        fs::write(&marker, from).unwrap();
        fs::write(
            dir.join("profile.pending"),
            serde_json::json!({"from":from,"to":to}).to_string(),
        )
        .unwrap();
        assert!(
            invoke(home, &["plan", "apply", to, "--switch-profile"], 3).contains("inconsistent")
        );
    }
}
