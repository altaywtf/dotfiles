//! Invoke the public candidate handler before launcher activation, in an isolated subprocess.
use std::{env, fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn audit_cli_repo() {
    if env::var_os("TEST_AUDIT_CHILD").is_some() {
        let root = env::current_dir().unwrap();
        assert!(root.join("fixture-marker").is_file());
        assert_eq!(env::var_os("PATH").unwrap(), root.join("bin").as_os_str());
        let args = ["repo", "--skip-mscp", "--format", "json"].map(str::to_owned);
        match dotfiles::audit::run(&root.join("home"), &args) {
            Ok(summary) => println!("{summary}"),
            Err((code, error)) => {
                assert_eq!(error, "");
                std::process::exit(code.into());
            }
        }
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    for dir in [".git", "home", "bin", "audit/secrets"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::write(root.join("fixture-marker"), "").unwrap();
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
        let result = Command::new(env::current_exe().unwrap())
            .env_clear()
            .current_dir(&root)
            .env("HOME", root.join("home"))
            .env("PATH", root.join("bin"))
            .env("TEST_AUDIT_CHILD", status)
            .args(["--exact", "audit_cli_repo", "--nocapture", "--quiet"])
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
        let rows = text
            .lines()
            .filter_map(|s| serde_json::from_str::<serde_json::Value>(s).ok())
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 1, "{text}");
        assert_eq!(rows[0]["status"], expected);
        assert_eq!(rows[0]["mscp"], "skipped");
        assert!(!root.join("home/.config").exists());
    }
}
