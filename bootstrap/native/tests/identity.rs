use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

#[path = "identity/git.rs"]
mod git;
#[path = "identity/helpers.rs"]
mod helpers;
#[path = "identity/human.rs"]
mod human;

const HUMAN: &str = r#"[principal]
name="Example"
email="example@example.org"
"#;

const APP: &str = r#"[principal]
kind="application"
name="example-app"
email="123+example-app[bot]@users.noreply.github.com"
[github]
provider="gh-app-auth"
app_id=1
[[github.installations]]
account="example"
id=2
patterns=["github.com/example/project"]
[[github.installations]]
account="other"
id=3
patterns=["github.com/other/*"]
[git]
transport="https"
signing="github-api"
"#;

fn init(home: &Path, text: &str, success: bool) -> Value {
    fs::write(home.join("input.toml"), text).unwrap();
    identity(home, &["init", "--from", "input.toml", "--json"], success)
}

fn identity(home: &Path, args: &[&str], success: bool) -> Value {
    let report = invoke(home, args, success);
    assert_eq!(
        report["status"],
        if success { "initialized" } else { "failed" }
    );
    report
}

fn isolated(home: &Path, program: &str) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("PATH", std::env::var_os("PATH").unwrap())
        .current_dir(home);
    command
}

fn invoke(home: &Path, args: &[&str], success: bool) -> Value {
    let output = isolated(home, env!("CARGO_BIN_EXE_dotfiles"))
        .arg("identity")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(if success { 0 } else { 1 }),
        "{args:?}"
    );
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    for marker in ["PRIVATE KEY", "AGE-SECRET", "fixture-secret"] {
        assert!(!stdout.contains(marker), "sensitive identity output");
    }
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert!(report["status"].is_string());
    for field in ["completed", "pending"] {
        if field == "completed" || report.get(field).is_some() {
            assert!(
                report[field]
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_string)),
                "{field} must be an array of strings"
            );
        }
    }
    if let Some(principal) = report.get("principal") {
        assert!(principal["email"].is_string());
    }
    report
}

#[test]
fn init_accepts_either_flag_order_and_inline_paths() {
    for (file, args) in [
        (
            "input.toml",
            &["init", "--json", "--from", "input.toml"][..],
        ),
        ("input.toml", &["init", "--from=input.toml", "--json"]),
        ("input.toml", &["init", "--json", "--from=input.toml"]),
        ("a=b.toml", &["init", "--from=a=b.toml"]),
        ("--json", &["init", "--from=--json"]),
        ("-", &["init", "--from", "-"]),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        fs::write(home.join(file), HUMAN).unwrap();
        let report = identity(home, args, true);
        assert_eq!(report["completed"], json!(["manifest.create"]));
        assert_eq!(
            report["manifest"],
            json!(home.join(".config/dotfiles/identity.toml"))
        );
    }
}

#[test]
fn invalid_identity_arguments_fail_before_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    for file in ["input.toml", "--json", "--unknown", "--from=input.toml"] {
        fs::write(home.join(file), HUMAN).unwrap();
    }
    for args in [
        &["init", "--from"][..],
        &["init", "--from="],
        &["init", "--from", ""],
        &["init", "--from", "--json"],
        &["init", "--json", "--from", "--unknown"],
        &["init", "--from", "--from=input.toml"],
        &["init", "--from=input.toml", "--from", "input.toml"],
        &["init", "--json", "--from=input.toml", "--json"],
        &["init", "--from=input.toml", "extra"],
        &["init", "--unknown", "--from=input.toml"],
        &["--json", "init", "--from=input.toml"],
        &["apply", "--from=input.toml"],
        &["doctor", "--json", "--json"],
    ] {
        let report = identity(home, args, false);
        assert_eq!(report["completed"], json!([]));
        assert_eq!(
            report["error"],
            "identity init --from FILE | plan | apply | doctor | show [--json]"
        );
        assert!(!home.join(".config").exists());
    }
}

#[test]
fn application_checks_every_destination_before_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let alias = tempfile::tempdir().unwrap();
    let link = alias.path().join("home");
    std::os::unix::fs::symlink(tmp.path(), &link).unwrap();
    let home = link.as_path();
    init(home, APP, true);
    let call = |action: &str, code: i32| invoke(home, &[action, "--json"], code == 0);
    assert_eq!(call("apply", 1)["completed"], json!([]));
    let config = home.join(".config/gh/extensions/gh-app-auth");
    fs::create_dir_all(config.join("keys")).unwrap();
    let key = config.join("keys/example-app.pem");
    fs::write(&key, "fixture-secret").unwrap();
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    let helper = home.join(".local/share/gh/extensions/gh-app-auth/gh-app-auth");
    fs::create_dir_all(helper.parent().unwrap()).unwrap();
    fs::write(
        &helper,
        "#!/bin/sh\necho fixture-secret >&2\n[ \"$*\" = 'list --verify-keys' ]\n",
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    let git = home.join(".gitconfig");
    fs::write(&git, "[user]\nname=existing").unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(call("apply", 1)["completed"], json!([]));
    assert!(!config.join("config.yml").exists());
    fs::remove_file(&git).unwrap();
    let directory = home.join(".config/git");
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o500)).unwrap();
    assert_eq!(call("plan", 1)["completed"], json!([]));
    assert_eq!(call("apply", 1)["completed"], json!([]));
    assert!(!config.join("config.yml").exists());
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    let changes = json!(["github.app", "git.helper", "git.author"]);
    assert_eq!(call("plan", 0)["planned"], changes);
    assert_eq!(call("doctor", 1)["status"], "changes_required");
    assert!(!git.exists());
    assert_eq!(call("apply", 0)["completed"], changes);
    assert!(
        fs::read_to_string(config.join("config.yml"))
            .unwrap()
            .contains("installation_id: 3")
    );
    assert_eq!(call("apply", 0)["completed"], json!([]));
    assert_eq!(call("doctor", 0)["status"], "ready");
    let helpers = isolated(home, "git")
        .args([
            "config",
            "--global",
            "--includes",
            "--get-all",
            "credential.https://github.com.helper",
        ])
        .output()
        .unwrap();
    assert!(helpers.status.success());
    assert_eq!(
        helpers.stdout,
        format!("\n!{} git-credential\n", helper.display()).as_bytes()
    );
    assert!(!home.join(".ssh").exists());
    assert!(!home.join(".config/fnox").exists());
    for name in [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GH_CONFIG_DIR",
        "GIT_CONFIG_GLOBAL",
        "XDG_CONFIG_HOME",
    ] {
        let output = isolated(home, env!("CARGO_BIN_EXE_dotfiles"))
            .env(name, "fixture-secret")
            .args(["identity", "doctor", "--json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stderr.is_empty());
        assert!(!String::from_utf8_lossy(&output.stdout).contains("fixture-secret"));
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["status"], "failed");
        assert_eq!(report["completed"], json!([]));
    }
    fs::write(&helper, "#!/bin/sh\necho fixture-secret\necho fixture-secret >&2\ntest -z \"${SSH_AUTH_SOCK-}${FNOX_AGE_KEY-}\"\n").unwrap();
    let verify = isolated(home, env!("CARGO_BIN_EXE_dotfiles"))
        .env("SSH_AUTH_SOCK", "fixture-secret")
        .env("FNOX_AGE_KEY", "fixture-secret")
        .args(["identity", "doctor", "--json"])
        .output()
        .unwrap();
    assert!(verify.status.success());
    assert!(verify.stderr.is_empty());
    assert!(!String::from_utf8_lossy(&verify.stdout).contains("fixture-secret"));
    fs::write(&helper, "#!/bin/sh\nexit 1\n").unwrap();
    assert_eq!(call("doctor", 1)["status"], "failed");
}

#[test]
fn reject_unreportable_paths_before_saving() {
    use std::os::unix::ffi::OsStrExt;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join(std::ffi::OsStr::from_bytes(b"test-\xff"));
    fs::write(tmp.path().join("input.toml"), HUMAN).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
        .env_clear()
        .env("HOME", &home)
        .current_dir(tmp.path())
        .args(["identity", "init", "--from", "input.toml"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["error"], "Absolute UTF-8 HOME required");
    if !rustix::process::getuid().is_root() {
        let dir = tmp.path().join(".config/dotfiles");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o300)).unwrap();
        let result = init(tmp.path(), HUMAN, false);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(result["completed"], json!([]));
        assert!(!dir.join("identity.toml").exists());
    }
}

#[test]
fn identical_initializers_publish_once() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("input.toml"), HUMAN).unwrap();
    let children: Vec<_> = (0..8)
        .map(|_| {
            Command::new(env!("CARGO_BIN_EXE_dotfiles"))
                .env_clear()
                .env("HOME", tmp.path())
                .current_dir(tmp.path())
                .args(["identity", "init", "--from", "input.toml"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut created = 0;
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        created += result["completed"].as_array().unwrap().len();
    }
    assert_eq!(created, 1);
}

#[test]
fn private_manifests_are_idempotent_and_never_replaced() {
    for text in [HUMAN, APP] {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let path = home.join(".config/dotfiles/identity.toml");
        let first = init(home, &format!("# fixture-secret\n{text}"), true);
        assert_eq!(first["completed"], json!(["manifest.create"]));
        assert_eq!(first["manifest"], json!(path));
        let saved = fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("fixture-secret"));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(init(home, text, true)["completed"], json!([]));
        init(home, if text == HUMAN { APP } else { HUMAN }, false);
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        init(home, text, false);
    }
}

#[test]
fn invalid_inputs_leave_the_home_unconfigured() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    for bad in [
        format!("{HUMAN}unexpected='fixture-secret'"),
        HUMAN.replace("Example", " Example "),
        HUMAN.replace("Example", r"Example\u0000"),
        format!("{HUMAN}[ssh]\nauthentication='~/.ssh/key.pub'\nsigning='~/.ssh/key'"),
        APP.replace("other/*", "example/*"),
        APP.replace("id=2", "id=0"),
        APP.replace("example-app[bot]", "other[bot]"),
    ] {
        init(home, &bad, false);
        assert!(!home.join(".config").exists());
    }
    symlink("missing", home.join(".config")).unwrap();
    init(home, HUMAN, false);
    assert!(!home.join("missing").exists());
}
