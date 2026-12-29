//! Exercise the candidate CLI against disposable scanner fixtures.
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn audit_cli_repo() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    for dir in [".git", "home", "bin", "audit/secrets"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::write(
        root.join("audit/secrets/trufflehog-allowlist.json"),
        r#"{"version":1,"findings":[]}"#,
    )
    .unwrap();
    for name in ["gitleaks", "trufflehog"] {
        let path = root.join("bin").join(name);
        fs::write(
            &path,
            "#!/bin/sh\necho hidden >&2\nexit \"$TEST_AUDIT_CHILD\"\n",
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    for (status, expected) in [("0", "pass"), ("1", "fail")] {
        let result = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .current_dir(&root)
            .env("HOME", root.join("home"))
            .env("PATH", root.join("bin"))
            .env("TEST_AUDIT_CHILD", status)
            .args(["audit", "repo", "--skip-mscp", "--format", "json"])
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(status.parse().unwrap()),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(result.stderr.is_empty());
        let text = String::from_utf8(result.stdout).unwrap();
        assert!(!text.contains("hidden"));
        let summary: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(summary["status"], expected);
        assert_eq!(summary["mscp"], "skipped");
        assert!(!root.join("home/.config").exists());
    }
}
