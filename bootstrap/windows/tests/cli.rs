use std::process::Command;

#[test]
fn invalid_usage_and_missing_local_app_data_fail_before_install() {
    for (args, code, message) in [
        (vec![], 2, "Usage:"),
        (vec!["--portable-sources"], 2, "NEW_DIRECTORY"),
        (vec!["--portable-sources", ""], 2, "NEW_DIRECTORY"),
        (
            vec!["--portable-sources", "new", "extra"],
            2,
            "NEW_DIRECTORY",
        ),
        (vec!["profile", "--apply"], 2, "Usage:"),
        (vec!["profile", "--check", "extra"], 2, "Usage:"),
        (vec!["profile", "--check"], 1, "LOCALAPPDATA"),
        (vec!["profile"], 1, "LOCALAPPDATA"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_dotfiles-windows"))
            .args(args)
            .env_remove("LOCALAPPDATA")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code));
        assert!(String::from_utf8_lossy(&output.stderr).contains(message));
        assert!(output.stdout.is_empty());
    }
}
