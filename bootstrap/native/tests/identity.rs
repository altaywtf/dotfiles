use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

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
    let output = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
        .env_clear()
        .env("HOME", home)
        .current_dir(home)
        .args(["identity", "init", "--from", "input.toml", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(if success { 0 } else { 1 }));
    assert!(output.stderr.is_empty());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("fixture-secret"));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["status"],
        if success { "initialized" } else { "failed" }
    );
    report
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
