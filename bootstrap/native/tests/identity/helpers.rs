use super::*;

fn install(source: &Path, path: &Path) {
    // A concurrent fork can inherit the test process's writable descriptors until
    // exec, making the next exec of that script fail with ETXTBSY on Linux.
    let status = Command::new("/usr/bin/install")
        .env_clear()
        .args(["-m", "700"])
        .arg(source)
        .arg(path)
        .status()
        .unwrap_or_else(|e| panic!("install {}: {e}", path.display()));
    assert!(status.success(), "install {}: {status}", path.display());
}

fn executable(path: &Path, script: &str) {
    let source = path.with_extension("fixture");
    fs::write(&source, script).unwrap();
    install(&source, path);
}

fn installed_helper(direct: bool, status: Option<i32>) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let bin = home.join("bin");
    fs::create_dir(&bin).unwrap();
    let helper = home.join("mise-github-token");
    install(
        Path::new(
            "../../chezmoi/private_dot_local/private_libexec/private_dotfiles/private_executable_mise-github-token",
        ),
        &helper,
    );
    let invoke = || {
        let result = isolated(home, helper.to_str().unwrap())
            .env("PATH", &bin)
            .env("MISE_CREDENTIAL_HOST", "github.example.com")
            .env("MISE_GITHUB_CREDENTIAL_COMMAND", "must not recurse")
            .output()
            .unwrap_or_else(|e| {
                panic!(
                    "launch installed mise-github-token (direct={direct}, status={status:?}): {e}"
                )
            });
        // Report known shell errors without copying credential output into CI logs.
        let stderr = String::from_utf8_lossy(&result.stderr);
        let cause = ["Text file busy", "Permission denied", "not found"]
            .into_iter()
            .find(|&message| stderr.contains(message))
            .unwrap_or("unexpected helper result");
        assert_eq!(
            result.status.code(),
            Some(status.unwrap_or(127)),
            "mise-github-token (direct={direct}): {cause}"
        );
        if status.is_some() {
            assert!(stderr.is_empty(), "unexpected helper stderr: {cause}");
        }
        result.stdout
    };
    let Some(status) = status else {
        assert!(invoke().is_empty());
        return;
    };
    executable(
        &bin.join("mise"),
        r#"#!/bin/sh
[ "$MISE_OFFLINE" = 1 ] && [ -z "$MISE_GITHUB_CREDENTIAL_COMMAND" ] || exit 18
printf '%s\n' "$@" > "$HOME/resolve"
printf '%s\n' "$HOME/gh"
"#,
    );
    let gh = if direct {
        bin.join("gh")
    } else {
        home.join("gh")
    };
    executable(
        &gh,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/args\"\nif [ {status} = 0 ]; then printf fixture-credential; fi\nexit {status}\n"
        ),
    );
    let expected = if status == 0 {
        "fixture-credential"
    } else {
        ""
    };
    assert!(
        invoke() == expected.as_bytes(),
        "unexpected credential output"
    );
    let args = home.join("args");
    assert_eq!(
        fs::read_to_string(&args).unwrap(),
        "auth\ntoken\n--hostname\ngithub.example.com\n"
    );
    fs::remove_file(args).unwrap();
    let resolve = home.join("resolve");
    if direct {
        assert!(!resolve.exists());
    } else {
        assert_eq!(
            fs::read_to_string(&resolve).unwrap(),
            format!("-C\n{}\nwhich\ngh\n--tool\ngh@latest\n", home.display())
        );
        fs::remove_file(resolve).unwrap();
    }
}

#[test]
fn installed_helper_missing_gh_returns_no_credential() {
    installed_helper(false, None);
}

#[test]
fn installed_helper_direct_success() {
    installed_helper(true, Some(0));
}

#[test]
fn installed_helper_direct_failure() {
    installed_helper(true, Some(17));
}

#[test]
fn installed_helper_offline_success() {
    installed_helper(false, Some(0));
}

#[test]
fn installed_helper_offline_failure() {
    installed_helper(false, Some(17));
}

#[test]
fn sudo_usage_and_configuration_errors_are_redacted() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let config = home.join("devbox.env");
    fs::write(&config, "SUDO_AGE_CIPHERTEXT_FILE=$HOME/fixture-secret").unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    for (args, code) in [
        (&["--"][..], 2),
        (&["--nested", "--"], 2),
        (&["--", "fixture-secret"], 1),
    ] {
        let output = isolated(home, env!("CARGO_BIN_EXE_dotfiles"))
            .env("DEVBOX_CONFIG", &config)
            .env("SUDO_PASSWORD_AGE", "fixture-secret")
            .args(["identity", "sudo"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code));
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("fixture-secret"));
    }
}
