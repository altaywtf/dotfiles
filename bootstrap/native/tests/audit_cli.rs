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

#[test]
fn native_entry_preserves_repo_paths_status_and_diagnostics() -> std::io::Result<()> {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::symlink;

    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "Darwin-arm64",
        ("linux", "aarch64") => "Linux-aarch64",
        ("linux", "x86_64") => "Linux-x86_64",
        _ => return Ok(()),
    };
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let repo = base.join("audit checkout");
    let home = base.join("fixture home");
    let release = base.join("local release");
    let bin = base.join("fixture bin");
    for dir in [&repo, &home, &release, &bin] {
        fs::create_dir(dir)?;
    }
    for dir in ["bootstrap/native", ".git", "audit/secrets"] {
        fs::create_dir_all(repo.join(dir))?;
    }
    let entry = repo.join("dotfiles");
    fs::write(&entry, include_str!("../../../dotfiles"))?;
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o755))?;
    fs::write(
        repo.join("bootstrap/native/launch.sh"),
        include_str!("../launch.sh"),
    )?;
    let allowlist = repo.join("audit/secrets/trufflehog-allowlist.json");
    let policy = r#"{"version":1,"findings":[]}"#;
    fs::write(&allowlist, policy)?;

    // Install a local release with a real executable digest. No downloads or host tools
    // beyond the launcher's native utilities can be reached via the fixture PATH.
    let cli = release.join("dotfiles");
    fs::copy(env!("CARGO_BIN_EXE_dotfiles"), &cli)?;
    let digest = hex::encode(Sha256::digest(fs::read(&cli)?));
    let revision = "a".repeat(40);
    let cache = home.join(".cache/dotfiles/releases").join(&revision);
    fs::create_dir_all(&cache)?;
    let pin = cache.join(format!("{platform}.pin"));
    let fields = format!("1.2.3 {} {digest}\n", "0".repeat(64));
    fs::write(&pin, &fields)?;
    for tool in [
        "readlink",
        "dirname",
        "sh",
        "uname",
        "awk",
        "sha256sum",
        "od",
        "tr",
    ] {
        let path = std::path::Path::new("/usr/bin").join(tool);
        symlink(
            if path.exists() {
                path
            } else {
                std::path::Path::new("/bin").join(tool)
            },
            bin.join(tool),
        )?;
    }
    let stub = |name: &str, script: &str| {
        let path = bin.join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{script}\n"))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
    };
    stub(
        "git",
        r#"[ "$1" = -C ] && [ "$3" = rev-parse ] && [ "$4" = --verify ] && [ "$5" = HEAD ] || exit 97
printf '%s\n' "$REVISION""#,
    )?;
    stub(
        "mise",
        r#"[ "$1" = --no-config ] && [ "$2" = where ] && [ "$3" = "$TOOL" ] || exit 98
printf '%s\n' "$RELEASE""#,
    )?;
    stub(
        "gitleaks",
        r#"[ "$PWD" = "$REPO" ] && [ "$#" = 6 ] && [ "$1" = detect ] && [ "$2" = --source ] && [ "$3" = "$REPO" ] || exit 99
[ "$4" = '--log-opts=HEAD --branches --remotes --tags' ] && [ "$5" = --redact ] && [ "$6" = --verbose ] || exit 99
echo hidden
echo hidden >&2
exit "$LEAKS""#,
    )?;
    stub(
        "trufflehog",
        r#"[ "$#" = 5 ] && [ "$1" = git ] && [ "$3" = --no-update ] && [ "$4" = --results=verified,unknown ] && [ "$5" = --json ] || exit 99
case "$2" in file://*/audit%20checkout/) ;; *) exit 99;; esac
echo hidden >&2
printf '%s' "$FINDINGS""#,
    )?;
    let tool = format!(
        "http:dotfiles-native[url=https://github.com/altaywtf/dotfiles/releases/download/v1.2.3/dotfiles-{platform}.tar.gz,checksum=sha256:{}]@1.2.3",
        "0".repeat(64)
    );
    let audit = |args: &[&str], leaks: &str, findings: &str| {
        Command::new(&entry)
            .current_dir(&base)
            .env_clear()
            .env("HOME", &home)
            .env("TMPDIR", &base)
            .env("PATH", &bin)
            .env("REPO", &repo)
            .env("REVISION", &revision)
            .env("RELEASE", &release)
            .env("TOOL", &tool)
            .env("LEAKS", leaks)
            .env("FINDINGS", findings)
            .arg("audit")
            .args(args)
            .output()
    };
    stub(
        "lynis",
        r#"printf 'lynis_version=3.1.4\nhardening_index=72\nlynis_tests_done=191\n' > "$6"
echo fixture > "$8""#,
    )?;
    stub("sw_vers", "echo 26.0")?;
    stub(
        "sudo",
        r#"[ "$1" = -n ] || exit 99
shift
if [ "$1" = true ]; then exit 0; fi
[ "$1" = zsh ] || exit 99
exec zsh "$2" "$3""#,
    )?;
    stub("zsh", r#"exec sh "$1" "$2""#)?;
    fs::create_dir_all(base.join("security checkout/.git"))?;
    for (dir, label) in [(&base, "caller"), (&repo, "checkout")] {
        let script = dir.join("check me");
        fs::write(
            &script,
            format!("#!/bin/sh\n[ \"$1\" = --check ] || exit 99\necho {label} > \"$HOME/ran\"\n"),
        )?;
        fs::set_permissions(script, fs::Permissions::from_mode(0o755))?;
    }
    for (keep, script, dest) in [
        (
            vec!["--keep-artifacts", "kept one"],
            vec![
                "--mscp-dir",
                "security checkout",
                "--mscp-script",
                "check me",
            ],
            "kept one",
        ),
        (
            vec!["--keep-artifacts=kept two"],
            vec!["--mscp-dir=security checkout", "--mscp-script=check me"],
            "kept two",
        ),
    ] {
        let host = audit(&[&["host", "--json"][..], &keep].concat(), "0", "")?;
        let scan = audit(&[&["repo", "--json"][..], &script].concat(), "0", "")?;
        assert!(host.status.success(), "{host:?}");
        assert!(scan.status.success(), "{scan:?}");
        assert!(
            home.join("ran").is_file(),
            "mSCP script did not run: {scan:?}"
        );
        assert_eq!(
            (
                repo.join(dest).exists(),
                fs::read_to_string(home.join("ran"))?
            ),
            (false, "caller\n".into())
        );
        fs::remove_file(home.join("ran"))?;
        assert_eq!(
            fs::read_to_string(base.join(dest).join("lynis.log"))?,
            "fixture\n"
        );
        assert!(base.join(dest).join("lynis-report.dat").is_file());
    }
    fs::remove_file(repo.join("check me"))?;
    let invoke = |format: &str, leaks: &str, findings: &str| {
        audit(&["repo", "--skip-mscp", format], leaks, findings)
    };
    for (leaks, findings, code, status, failed, warnings) in [
        ("0", "", 0, "pass", 0, 0),
        ("1", "", 1, "fail", 1, 0),
        ("0", "hidden", 1, "fail", 1, 0),
        ("1", "hidden", 1, "fail", 2, 0),
        ("missing", "", 0, "warn", 0, 1),
    ] {
        if leaks == "missing" {
            fs::remove_file(bin.join("gitleaks"))?;
        }
        let output = invoke("--json", leaks, findings)?;
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(text.ends_with('\n'));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text)?,
            serde_json::json!({
                "audit":"repo-security", "mscp":"skipped", "status":status, "failed":failed, "warnings":warnings
            })
        );
    }
    let invalid = invoke("--format=hidden", "0", "")?;
    assert_eq!(invalid.status.code(), Some(2));
    assert!(invalid.stdout.is_empty());
    let diagnostic = String::from_utf8(invalid.stderr).unwrap();
    assert!(diagnostic.starts_with("Usage: dotfiles audit"));
    assert!(!diagnostic.contains("hidden"));
    assert_eq!(fs::read_to_string(&pin)?, fields);
    assert_eq!(fs::read_to_string(&allowlist)?, policy);
    assert!(!home.join(".config").exists());
    assert_eq!(fs::read_dir(&repo)?.count(), 4);
    fs::create_dir_all(home.join(".config/dotfiles"))?;
    fs::write(home.join(".config/dotfiles/profile"), "devbox\n")?;
    for (dir, user) in [(&base, "caller"), (&repo, "checkout")] {
        fs::write(dir.join("local config"), format!("DEVBOX_USER={user}\n"))?;
    }
    for args in [
        &["--config", "local config"][..],
        &["--config=local config"][..],
    ] {
        let result = audit(&[&["devbox", "--json"][..], args].concat(), "0", "")?;
        let summary: serde_json::Value = serde_json::from_slice(&result.stdout)?;
        assert_eq!(summary["devbox_user"], "caller", "{result:?}");
    }
    Ok(())
}
