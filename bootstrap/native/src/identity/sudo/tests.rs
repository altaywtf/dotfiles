use super::*;

#[test]
fn config_lines_expand_home_without_running_shell_code() {
    let values = parse(
        "# comment\r\nDEVBOX_USER=example\r\nSUDO_AGE_CIPHERTEXT_FILE=\"$HOME/vault/sudo.age\"\r\nSUDO_AGE_IDENTITY_FILE='${HOME}/id.txt'\r\nlowercase=ignored\r\n",
        "/home/example",
    );
    assert_eq!(
        values,
        HashMap::from([
            ("DEVBOX_USER".into(), "example".into()),
            (
                "SUDO_AGE_CIPHERTEXT_FILE".into(),
                "/home/example/vault/sudo.age".into()
            ),
            (
                "SUDO_AGE_IDENTITY_FILE".into(),
                "/home/example/id.txt".into()
            ),
        ])
    );
    let other = parse("X=first\nX=$(echo fixture)=last\n1X=no\n_BAD=no", "/");
    assert_eq!(
        other,
        HashMap::from([("X".into(), "$(echo fixture)=last".into())])
    );
}

#[test]
fn config_path_respects_devbox_override() {
    let home = Path::new("/home/example");
    for empty in [None, Some(PathBuf::new())] {
        assert_eq!(
            config_path(home, empty),
            home.join(".config/dotfiles/devbox.env")
        );
    }
    let custom = PathBuf::from("/tmp/devbox.env");
    assert_eq!(config_path(home, Some(custom.clone())), custom);
}

fn put(path: &Path, text: &str, mode: u32) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn fixture(home: &Path) -> Sudo<'_> {
    let config = home.join("devbox.env");
    put(
        &config,
        "SUDO_AGE_CIPHERTEXT_FILE='$HOME/test file'\nSUDO_AGE_IDENTITY_FILE=$HOME/key",
        0o600,
    );
    put(&home.join("test file"), "   fixture-secret\n", 0o600);
    put(&home.join("key"), "fixture-key", 0o600);
    let temporary = home.join("stage");
    fs::create_dir(&temporary).unwrap();
    put(
        &home.join("usr/bin/age"),
        r#"#!/bin/sh
set -eu
test "$#" = 4 && test "$1" = --decrypt && test "$2" = -i || exit 41
test "$(cat "$3")" = fixture-key
test "$(cat "$4")" = fixture-secret
echo synthetic
"#,
        0o700,
    );
    Sudo {
        home,
        config,
        identity: None,
        temporary,
        root: home,
    }
}

#[test]
fn configured_sudo_delegates_argv_and_cleans_up_after_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let h = tmp.path();
    let mut sudo = fixture(h);
    let program = h.join("usr/bin/sudo");
    let args = ["select", "--no-color", "test release"];
    let command = Path::new("/example/xcodes");
    put(
        &program,
        r#"#!/bin/sh
set -eu
test "$#" = 9
test "$1 $2 $3" = "-k -A -p"
test -z "$4"
test "$5" = --
test "$6" = /example/xcodes
test "$7" = select
test "$8" = --no-color
test "$9" = 'test release'
test "$("$SUDO_ASKPASS")" = synthetic
exit 17
"#,
        0o700,
    );
    let alternate = h.join("alternate");
    put(&alternate, "fixture-key", 0o600);
    sudo.identity = Some(alternate);
    put(&h.join("key"), "unused", 0o600);
    let status = sudo.execute(command, &args, false).unwrap().unwrap();
    assert_eq!(status.code(), Some(17));
    assert_eq!(fs::read_dir(&sudo.temporary).unwrap().count(), 0);
    assert_eq!(
        fs::read_to_string(h.join("test file")).unwrap(),
        "   fixture-secret\n"
    );
}

#[test]
fn license_uses_default_identity_and_only_unconfigured_hosts_allow_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let sudo = fixture(home);
    put(
        &sudo.config,
        "SUDO_AGE_CIPHERTEXT_FILE='$HOME/test file'",
        0o600,
    );
    let execute = || {
        sudo.execute(
            Path::new("/usr/bin/xcodebuild"),
            &["-license", "accept"],
            false,
        )
    };
    assert!(execute().is_err());
    put(
        &home.join(".config/dotfiles/sudo-age-identity.txt"),
        "fixture-key",
        0o600,
    );
    // Spawn failure after staging must also remove the temporary helper.
    assert_eq!(execute().unwrap_err().1, "Cannot run sudo command");
    assert_eq!(fs::read_dir(&sudo.temporary).unwrap().count(), 0);
    put(
        &home.join("usr/bin/sudo"),
        r#"#!/bin/sh
set -eu
test "$#" = 8
test "$*" = '-k -A -p  -- /usr/bin/xcodebuild -license accept'
test -z "${SUDO_PASSWORD_AGE-}${SUDO_AGE_BIN-}${SUDO_AGE_IDENTITY_FILE-}${SUDO_AGE_CIPHERTEXT_FILE-}"
test "$("$SUDO_ASKPASS")" = synthetic
"#,
        0o700,
    );
    assert!(execute().unwrap().unwrap().success());
    assert_eq!(fs::read_dir(&sudo.temporary).unwrap().count(), 0);
    fs::remove_file(home.join("usr/bin/age")).unwrap();
    assert_eq!(execute().unwrap_err().1, "Missing age");
}

#[test]
fn nested_validation_gates_the_unprivileged_child() {
    let tmp = tempfile::tempdir().unwrap();
    let h = tmp.path();
    let sudo = fixture(h);
    let program = h.join("usr/bin/sudo");
    let child = h.join("restart");
    let marker = h.join("ran");
    put(
        &child,
        "#!/bin/sh\nset -eu\ntest \"$(\"$SUDO_ASKPASS\")\" = synthetic\ntouch \"$1\"\nexit 23\n",
        0o700,
    );
    let invoke = || sudo.execute(&child, &[marker.to_str().unwrap()], true);
    put(&program, "#!/bin/sh\nexit 31\n", 0o700);
    assert_eq!(invoke().unwrap_err().0, 31);
    assert!(!marker.exists());
    assert_eq!(fs::read_dir(&sudo.temporary).unwrap().count(), 0);
    put(
        &program,
        "#!/bin/sh\nset -eu\ntest \"$#\" = 5\ntest \"$*\" = '-k -A -p  -v'\ntest \"$(\"$SUDO_ASKPASS\")\" = synthetic\n",
        0o700,
    );
    assert_eq!(invoke().unwrap().unwrap().code(), Some(23));
    assert!(marker.exists());
    assert_eq!(fs::read_dir(&sudo.temporary).unwrap().count(), 0);
}

#[test]
fn unsafe_or_empty_credentials_never_trigger_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let h = tmp.path();
    let sudo = fixture(h);
    let invoke = || sudo.execute(Path::new("/example"), &[], false);
    for file in ["key", "test file", "devbox.env"] {
        let path = h.join(file);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(invoke().unwrap_err().1.contains("0600"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    put(&h.join("test file"), " \n", 0o600);
    assert_eq!(invoke().unwrap_err().1, "Empty sudo ciphertext");
    fs::remove_file(h.join("test file")).unwrap();
    symlink(h.join("key"), h.join("test file")).unwrap();
    assert!(invoke().unwrap_err().1.contains("0600"));
    put(&sudo.config, "DEVBOX_USER=example", 0o600);
    assert!(invoke().unwrap().is_none());
    fs::remove_file(&sudo.config).unwrap();
    assert!(invoke().unwrap().is_none());
    assert_eq!(fs::read_dir(&sudo.temporary).unwrap().count(), 0);
}
