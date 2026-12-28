use super::{Action::*, *};
use std::os::unix::fs::{PermissionsExt, symlink};
use tempfile::tempdir;

fn file(home: &Path, name: &str, text: &str) -> PathBuf {
    let path = home.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

fn fake(home: &Path, name: &str, script: &str) {
    let path = file(
        home,
        name,
        &format!("#!/bin/sh\nset -eu\necho \"{name} $*\" >> \"$HOME/calls\"\n{script}\n"),
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn fixture(home: &Path) -> Scheduler<'_> {
    Scheduler {
        home,
        uid: 501,
        daemons: home,
        interactive: false,
        config: home.join("devbox.env"),
        identity: None,
        temporary: home.to_owned(),
        bin: Some(home),
    }
}

fn calls(home: &Path) -> String {
    fs::read_to_string(home.join("calls")).unwrap_or_default()
}

#[test]
fn usage_rejects_missing_unknown_and_extra_arguments() {
    for args in [
        vec![],
        vec!["update".into()],
        vec!["run".into(), "extra".into()],
    ] {
        assert_eq!(run(Path::new(""), &args).unwrap_err().0, 2);
    }
}

#[test]
fn timer_enrollment_requires_units_linger_and_reload() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let s = fixture(h);
    let marker = file(h, &format!("{UPDATES}/{MARKER}"), "");
    for suffix in ["timer", "service"] {
        assert!(s.manage(Enable, false).unwrap_err().1.contains(suffix));
        file(
            h,
            &format!(".config/systemd/user/dotfiles-software-update.{suffix}"),
            "",
        );
    }
    assert_eq!(calls(h), "");
    fake(h, "loginctl", "echo no");
    assert!(s.manage(Enable, false).unwrap_err().1.contains("lingering"));
    fake(h, "loginctl", "echo yes");
    fake(h, "systemctl", "exit 9");
    assert!(
        s.manage(Enable, false)
            .unwrap_err()
            .1
            .contains("daemon-reload exited 9")
    );
    assert!(marker.exists());
    assert!(!calls(h).contains("--now"));
    fake(h, "systemctl", "exit 0");
    s.manage(Enable, false).unwrap();
    assert!(calls(h).ends_with("loginctl show-user 501 --property=Linger --value\nsystemctl --user daemon-reload\nsystemctl --user enable --now dotfiles-software-update.timer\n"));
    assert!(!marker.exists());
}

#[test]
fn removed_runner_requires_manual_repair_before_reenrollment() {
    for mac in [false, true] {
        let tmp = tempdir().unwrap();
        let h = tmp.path();
        let s = fixture(h);
        let marker = file(h, &format!("{UPDATES}/{MARKER}"), "");
        file(h, ".config/dotfiles/profile", "workstation\n");
        file(h, ".config/systemd/user/dotfiles-software-update.timer", "");
        fake(h, "loginctl", "echo yes");
        fake(h, "systemctl", "exit 0");
        fake(h, "id", "echo fixture");
        fake(h, "plutil", "exit 0");
        fake(
            h,
            "launchctl",
            r#"case "$1" in
print) test -f "$HOME/loaded" ;;
bootstrap) : > "$HOME/loaded" ;;
esac"#,
        );
        let checkout = h.join("my checkout & co");
        fs::create_dir(&checkout).unwrap();
        let job = if mac {
            file(
                h,
                AGENT,
                &format!(
                    "<string>node</string><string>{}/maintenance/run.ts</string><string>software-update</string>",
                    quick_xml::escape::escape(checkout.to_str().unwrap())
                ),
            )
        } else {
            file(
                h,
                ".config/systemd/user/dotfiles-software-update.service",
                &format!(
                    "ExecStart=\"node\" \"{}/maintenance/run.ts\" software-update -- topgrade",
                    checkout.display()
                ),
            )
        };
        let runner = file(&checkout, "maintenance/run.ts", "");
        check_job(&job, mac).unwrap();
        fs::remove_file(&runner).unwrap();
        assert_eq!(s.manage(Enable, mac).unwrap_err().1, RECOVERY);
        assert!(marker.exists());
        assert!(!calls(h).contains("enable"));
        assert!(!h.join(UPDATES).join(PENDING).exists());
        let native = file(&checkout, "dotfiles", "");
        let repaired = if mac {
            format!(
                "<string>{}</string><string>software-update</string>",
                quick_xml::escape::escape(native.to_str().unwrap())
            )
        } else {
            format!(
                "ExecStart=\"{}\" software-update -- topgrade",
                native.display()
            )
        };
        fs::write(job, repaired).unwrap();
        if mac {
            fake(
                h,
                "launchctl",
                r#"case "$1 $2" in
"print system/"*) exit 1 ;;
"print gui/"*)
    if ! test -f "$HOME/unloaded"; then
        echo "arguments = {
node
$HOME/my checkout & co/maintenance/run.ts
software-update
}"
    else
        test -f "$HOME/loaded"
    fi ;;
"bootout "*) : > "$HOME/unloaded" ;;
"bootstrap "*) : > "$HOME/loaded" ;;
esac"#,
            );
            assert!(s.manage(Status, true).unwrap_err().1.contains(RECOVERY));
            assert_eq!(s.manage(Enable, true).unwrap_err().1, RECOVERY);
        }
        s.manage(Disable, mac).unwrap();
        assert!(marker.exists());
        s.manage(Enable, mac).unwrap();
        assert!(!marker.exists());
        assert!(!runner.exists());
    }
}

#[test]
fn interrupted_enrollment_keeps_disabled_marker_until_retry() {
    for mac in [false, true] {
        let tmp = tempdir().unwrap();
        let h = tmp.path();
        let s = fixture(h);
        let marker = file(h, &format!("{UPDATES}/{MARKER}"), "");
        let pending = h.join(UPDATES).join(PENDING);
        file(h, ".config/dotfiles/profile", "workstation\n");
        file(h, AGENT, "");
        file(h, ".config/systemd/user/dotfiles-software-update.timer", "");
        file(
            h,
            ".config/systemd/user/dotfiles-software-update.service",
            "",
        );
        fake(h, "id", "echo fixture");
        fake(h, "plutil", "exit 0");
        fake(h, "loginctl", "echo yes");
        fake(
            h,
            "systemctl",
            r#"if test "$2" = enable && ! test -f "$HOME/loaded"; then
    : > "$HOME/loaded"
    exit 17
fi"#,
        );
        fake(
            h,
            "launchctl",
            r#"case "$1" in
print) test -f "$HOME/loaded" ;;
bootstrap) : > "$HOME/loaded"; exit 17 ;;
esac"#,
        );
        assert!(s.manage(Enable, mac).unwrap_err().1.contains("exited 17"));
        assert!(marker.exists());
        assert_eq!(fs::read(&pending).unwrap(), b"enable");
        assert!(
            s.manage(Status, mac)
                .unwrap_err()
                .1
                .contains("Incomplete schedule enable")
        );
        assert!(marker.exists());
        s.manage(Enable, mac).unwrap();
        assert!(!pending.exists());
        assert!(!marker.exists());
        if mac {
            assert_eq!(calls(h).matches("launchctl bootstrap").count(), 1);
        }
    }
}

#[test]
fn unsafe_marker_and_receipt_never_follow_links() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let s = fixture(h);
    let target = file(h, "target", "unchanged");
    let updates = h.join(UPDATES);
    fs::create_dir_all(&updates).unwrap();
    symlink(&target, updates.join(PENDING)).unwrap();
    assert!(
        s.manage(Disable, false)
            .unwrap_err()
            .1
            .contains("unsafe path")
    );
    assert!(calls(h).is_empty());
    for name in [MARKER, "software-update.json"] {
        symlink(&target, updates.join(name)).unwrap();
    }
    assert!(s.record(Disable).is_err());
    assert!(s.record(Enable).is_err());
    assert!(s.receipt().is_err());
    assert_eq!(fs::read_to_string(target).unwrap(), "unchanged");
}

#[test]
fn timer_disable_collects_failures_and_run_never_enrolls() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let s = fixture(h);
    let marker = h.join(UPDATES).join(MARKER);
    assert_eq!(s.manage(Disable, false).unwrap_err().1.lines().count(), 2);
    fake(h, "systemctl", "exit 7");
    assert_eq!(
        s.manage(Disable, false)
            .unwrap_err()
            .1
            .matches("exited 7")
            .count(),
        2
    );
    assert_eq!(
        calls(h),
        "systemctl --user disable --now dotfiles-software-update.timer\nsystemctl --user stop dotfiles-software-update.service\n"
    );
    assert!(!marker.exists());
    assert_eq!(fs::read(h.join(UPDATES).join(PENDING)).unwrap(), b"disable");
    fake(h, "systemctl", "exit 0");
    let _writer = fs::OpenOptions::new()
        .write(true)
        .open(h.join("systemctl"))
        .unwrap();
    s.manage(Disable, false).unwrap();
    assert!(!h.join(UPDATES).join(PENDING).exists());
    assert_eq!(
        marker.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    s.manage(Run, false).unwrap();
    assert!(
        calls(h).ends_with("systemctl --user start --no-block dotfiles-software-update.service\n")
    );
    assert!(marker.exists());
}

#[test]
fn timer_status_keeps_last_result_and_receipt_when_unhealthy() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let s = fixture(h);
    file(
        h,
        &format!("{UPDATES}/software-update.json"),
        r#"{"exitCode":7}"#,
    );
    fake(
        h,
        "systemctl",
        r#"case "$2" in
is-enabled) echo enabled ;;
is-active) echo active ;;
show)
    if test "$4" != NeedDaemonReload; then echo ExecMainStatus=7
    elif test -f "$HOME/$6.stale"; then echo yes
    elif test -f "$HOME/$6.failed"; then exit 1
    else echo no; fi ;;
list-timers) echo tomorrow ;;
esac"#,
    );
    fake(h, "loginctl", "echo no");
    let error = s.manage(Status, false).unwrap_err().1;
    assert!(error.contains(
        "timer: enabled (active)\nnext: tomorrow\nlast ExecMainStatus=7\nreceipt: {\"exitCode\":7}"
    ));
    assert!(error.contains("stops at logout"));
    fake(h, "loginctl", "echo yes");
    s.manage(Status, false).unwrap();
    for unit in [
        "dotfiles-software-update.service",
        "dotfiles-software-update.timer",
    ] {
        let stale = file(h, &format!("{unit}.stale"), "");
        let error = s.manage(Status, false).unwrap_err().1;
        assert!(error.contains(&format!("{unit} changed on disk")));
        assert!(error.contains("systemctl --user daemon-reload"));
        assert!(error.contains("receipt:"));
        fs::remove_file(stale).unwrap();
        let failed = file(h, &format!("{unit}.failed"), "");
        let error = s.manage(Status, false).unwrap_err().1;
        assert!(error.contains(&format!("Cannot read NeedDaemonReload for {unit}")));
        fs::remove_file(failed).unwrap();
    }
    fake(h, "systemctl", "echo inactive\nexit 3");
    assert!(
        s.manage(Status, false)
            .unwrap_err()
            .1
            .contains("is inactive")
    );
}

const AGENT: &str = "Library/LaunchAgents/local.dotfiles.software-update.plist";
const DAEMON: &str = "local.dotfiles.software-update.fixture.plist";

#[test]
fn agent_enrollment_checks_ownership_and_retains_loaded_job() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let s = fixture(h);
    fake(h, "id", "echo fixture");
    fake(
        h,
        "launchctl",
        r#"case "$1" in
print) test -f "$HOME/loaded" ;;
bootstrap) : > "$HOME/loaded" ;;
esac"#,
    );
    fake(h, "plutil", "exit 0");
    assert_eq!(s.manage(Enable, true).unwrap_err().0, 3);
    let profile = file(h, ".config/dotfiles/profile", "workstation\n");
    let pending = file(
        h,
        ".config/dotfiles/profile.pending",
        r#"{"from":"workstation","to":"base"}"#,
    );
    assert!(
        s.manage(Enable, true)
            .unwrap_err()
            .1
            .contains("switch pending")
    );
    fs::remove_file(pending).unwrap();
    let plist = file(h, AGENT, "");
    fs::set_permissions(&plist, fs::Permissions::from_mode(0o622)).unwrap();
    assert!(
        s.manage(Enable, true)
            .unwrap_err()
            .1
            .contains("owning user")
    );
    fs::remove_file(&plist).unwrap();
    symlink(profile, &plist).unwrap();
    assert!(s.manage(Enable, true).unwrap_err().1.contains("symlink"));
    fs::remove_file(&plist).unwrap();
    file(h, AGENT, "");
    let daemon = file(h, DAEMON, "");
    assert!(
        s.manage(Enable, true)
            .unwrap_err()
            .1
            .contains("already enrolled")
    );
    assert!(!calls(h).contains("launchctl enable"));
    fs::remove_file(daemon).unwrap();
    s.manage(Enable, true).unwrap();
    assert!(calls(h).ends_with(&format!("plutil -lint {0}\nlaunchctl enable gui/501/local.dotfiles.software-update\nlaunchctl bootstrap gui/501 {0}\nlaunchctl print gui/501/local.dotfiles.software-update\n",plist.display())));
    assert!(s.manage(Enable, true).unwrap().contains("retained"));
    assert_eq!(calls(h).matches("bootstrap").count(), 1);
}

#[test]
fn gui_run_propagates_exit_and_disable_checks_daemon_before_marking() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let s = fixture(h);
    fake(h, "id", "echo fixture");
    fake(
        h,
        "launchctl",
        r#"if test "$1" = kickstart; then exit 5; fi"#,
    );
    assert_eq!(s.manage(Run, true).unwrap_err().0, 5);
    assert!(calls(h).ends_with("launchctl kickstart gui/501/local.dotfiles.software-update\n"));
    assert!(
        s.manage(Disable, true)
            .unwrap_err()
            .1
            .contains("still enrolled")
    );
    assert!(calls(h).contains("launchctl bootout gui/501/local.dotfiles.software-update"));
    let marker = h.join(UPDATES).join(MARKER);
    assert!(!marker.exists());
    fake(h, "launchctl", r#"test "$1" != print"#);
    assert!(
        s.manage(Run, true)
            .unwrap_err()
            .1
            .contains("enable the scheduler first")
    );
    s.manage(Disable, true).unwrap();
    assert!(marker.exists());
    assert_eq!(calls(h).matches("bootout").count(), 1);
}

#[test]
fn daemon_uses_terminal_aware_sudo_without_configuration() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let mut s = fixture(h);
    fake(
        h,
        "launchctl",
        r#"case "$2" in system/*) exit 0 ;; *) exit 1 ;; esac"#,
    );
    fake(h, "id", "echo fixture");
    fake(h, "sudo", "exit 9");
    let args = "-- /bin/launchctl kickstart system/local.dotfiles.software-update.fixture\n";
    assert_eq!(s.manage(Run, true).unwrap_err().0, 9);
    assert!(calls(h).ends_with(&format!("sudo -n {args}")));
    s.interactive = true;
    assert_eq!(s.manage(Run, true).unwrap_err().0, 9);
    assert!(calls(h).ends_with(&format!("sudo {args}")));
}

pub(super) fn private(home: &Path, name: &str, text: &str) -> PathBuf {
    let path = file(home, name, text);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    path
}

pub(super) fn configured_daemon(h: &Path) -> Scheduler<'_> {
    fake(h, "id", "echo fixture");
    fake(
        h,
        "launchctl",
        r#"case "$2" in system/*) exit 0 ;; *) exit 1 ;; esac"#,
    );
    fake(
        h,
        "sudo",
        r#"
test "$#" -eq 8
test "$1" = -k && test "$2" = -A && test "$3" = -p && test -z "$4" || exit 31
test "$5" = -- && test "$6" = /bin/launchctl && test "$7" = kickstart || exit 32
test "$8" = system/local.dotfiles.software-update.fixture
test "$SUDO_ASKPASS" = "$HOME/identity/sudo-age-askpass.sh"
test "$SUDO_AGE_BIN" = "$HOME/opt/homebrew/bin/age"
test -z "${SUDO_PASSWORD_AGE+x}"
test -f "$SUDO_AGE_CIPHERTEXT_FILE"
test "$SUDO_AGE_CIPHERTEXT_FILE" != "$HOME/encrypted fixture"
read -r data < "$SUDO_AGE_CIPHERTEXT_FILE"
test "$data" = synthetic
echo "$SUDO_AGE_CIPHERTEXT_FILE" > "$HOME/staged"
echo "$SUDO_AGE_IDENTITY_FILE" > "$HOME/selected"
if test -f "$HOME/fail"; then exit 12; fi"#,
    );
    fake(h, "identity/sudo-age-askpass.sh", "exit 99");
    fake(h, "opt/homebrew/bin/age", "exit 99");
    private(
        h,
        "devbox.env",
        r#"SUDO_AGE_CIPHERTEXT_FILE=ignored
SUDO_AGE_CIPHERTEXT_FILE="$HOME/encrypted fixture"
SUDO_AGE_IDENTITY_FILE='${HOME}/identity fixture'"#,
    );
    private(h, "encrypted fixture", " synthetic\n");
    private(h, "identity fixture", "unused");
    fixture(h)
}

#[test]
fn configured_daemon_only_stages_ciphertext_for_fixed_kickstart() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let s = configured_daemon(h);
    s.manage(Run, true).unwrap();
    assert_eq!(
        fs::read_to_string(h.join("selected")).unwrap().trim(),
        h.join("identity fixture").to_str().unwrap()
    );
    for failure in [false, true] {
        if failure {
            file(h, "fail", "");
            assert_eq!(s.manage(Run, true).unwrap_err().0, 12);
        }
        let staged = fs::read_to_string(h.join("staged")).unwrap();
        let parent = Path::new(staged.trim()).parent().unwrap();
        assert_eq!(parent.parent(), Some(h));
        assert!(!parent.exists());
    }
    assert!(!calls(h).contains("synthetic"));
    assert!(!calls(h).contains("node "));
}

#[test]
fn configured_daemon_refuses_invalid_files_before_sudo() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let s = configured_daemon(h);
    for name in [
        "devbox.env",
        "encrypted fixture",
        "identity fixture",
        "identity/sudo-age-askpass.sh",
        "opt/homebrew/bin/age",
        "sudo",
    ] {
        let path = h.join(name);
        let original = path.metadata().unwrap().permissions();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(s.manage(Run, true).is_err(), "{name}");
        fs::set_permissions(path, original).unwrap();
    }
    private(h, "encrypted fixture", " \n");
    assert!(s.manage(Run, true).is_err());
    fake(h, "id", "echo invalid/name");
    assert!(s.manage(Run, true).unwrap_err().1.contains("unsupported"));
    assert!(!calls(h).contains("sudo "));
}

#[test]
fn agent_status_detects_added_and_removed_settings_without_flagging_launchd_extras() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let s = fixture(h);
    file(h, AGENT, "");
    fake(
        h,
        "launchctl",
        r#"echo 'arguments = {
/checkout/dotfiles
software-update
--
topgrade
}
inherited environment = {
NO_COLOR => 1
}'
if test -f "$HOME/extras"; then
    echo 'environment = {
XPC_SERVICE_NAME => local.dotfiles.software-update
OSLogRateLimit => 64'
    if test -f "$HOME/color"; then echo 'NO_COLOR => 1'; fi
    echo '}'
fi"#,
    );
    fake(
        h,
        "plutil",
        r#"echo '{"ProgramArguments":["/checkout/dotfiles","software-update","--","topgrade"],"EnvironmentVariables":{"NO_COLOR":"1"}}'"#,
    );
    let drift = || {
        let report = s.manage(Status, true).unwrap();
        assert!(
            report.contains("WARNING: EnvironmentVariables.NO_COLOR differs"),
            "{report}"
        );
        assert!(report.contains("Reload required"));
        assert!(!report.contains("match the on-disk plist"));
    };
    let matches = || {
        let report = s.manage(Status, true).unwrap();
        assert!(report.contains("match the on-disk plist"), "{report}");
        assert!(!report.contains("Reload required"));
    };
    drift();
    file(h, "extras", "");
    file(h, "color", "");
    matches();
    fake(
        h,
        "plutil",
        r#"echo '{"ProgramArguments":["/checkout/dotfiles","software-update","--","topgrade"]}'"#,
    );
    drift();
    fs::remove_file(h.join("color")).unwrap();
    matches();
}

#[test]
fn daemon_status_reports_drift_and_latest_failed_steps() {
    let tmp = tempdir().unwrap();
    let h = tmp.path();
    let s = fixture(h);
    fake(h, "id", "echo fixture");
    fake(
        h,
        "launchctl",
        r#"case "$2" in gui/*) exit 1 ;; esac
echo 'arguments = {
/checkout/dotfiles
software-update
--
topgrade
}'"#,
    );
    fake(
        h,
        "plutil",
        r#"echo '{"ProgramArguments":["node","/checkout/maintenance/run.ts","software-update","--","topgrade"]}'"#,
    );
    file(h, DAEMON, "");
    file(
        h,
        "Library/Logs/dotfiles/software-update.log",
        "―― old - Summary ――\nold: FAILED\nhygiene warning: failed: disk\n―― new - Summary ――\nnew: FAILED\nnew: FAILED\n",
    );
    let report = s.manage(Status, true).unwrap();
    assert!(report.contains("Failed step: new\nFailed check: disk"));
    assert!(!report.contains("Failed step: old"));
    assert!(report.contains("no update receipt exists"));
    assert!(report.contains("ProgramArguments differ"));
    assert!(report.contains("host's provisioning"));
    fake(
        h,
        "launchctl",
        r#"case "$2" in gui/*) exit 1 ;; esac
echo "arguments = {
node
$HOME/old checkout/maintenance/run.ts
}""#,
    );
    let error = s.manage(Status, true).unwrap_err().1;
    assert!(error.contains(RECOVERY));
    assert!(error.contains("Failed step: new"));
    fake(h, "launchctl", "exit 1");
    assert!(s.manage(Status, true).unwrap_err().1.contains("not loaded"));
}
