use serde_json::{Value, json};
use std::process::Command;

#[test]
fn template_data_needs_no_checkout_runtime_or_saved_profile() {
    let home = tempfile::tempdir().unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dotfiles"))
            .env_clear()
            .current_dir(home.path())
            .arg("profile-data")
            .args(args)
            .output()
            .unwrap()
    };
    for (name, enabled) in [
        ("base", &[][..]),
        ("base personal", &["personal"]),
        ("agent", &["agent"]),
        ("devbox", &["devbox", "tailscale"]),
        ("devbox managed", &["devbox", "managed"]),
        (
            "devbox personal",
            &["devbox", "personal", "personalHost", "tailscale"],
        ),
        ("workstation", &["workstation"]),
        (
            "workstation personal",
            &["workstation", "personal", "personalHost", "tailscale"],
        ),
    ] {
        let out = invoke(&[name]);
        assert!(out.status.success(), "{name}: {out:?}");
        let mut profile = json!({});
        for key in [
            "agent",
            "devbox",
            "managed",
            "personal",
            "personalHost",
            "tailscale",
            "workstation",
        ] {
            profile[key] = json!(enabled.contains(&key));
        }
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
            json!({"profile": profile}),
            "{name}"
        );
    }
    for args in [
        &[][..],
        &["agent personal"],
        &["devbox", "managed"],
        &["base managed"],
    ] {
        let out = invoke(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty());
    }
    assert_eq!(home.path().read_dir().unwrap().count(), 0);
}
