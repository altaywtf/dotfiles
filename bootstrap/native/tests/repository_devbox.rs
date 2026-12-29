#[test]
fn devbox_service_usage_does_not_query_the_host() {
    for (flag, code) in [("--help", 0), ("--unknown", 2)] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .args(["devbox-services", flag])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code));
        let text = if code == 0 {
            output.stdout
        } else {
            output.stderr
        };
        assert!(String::from_utf8(text).unwrap().contains("devbox-services"));
    }
}
