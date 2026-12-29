use std::{fs, io, os::unix::fs::PermissionsExt};
pub(super) const PIN: &str = r#"{"version":1,"release":"27.3","build":"27C47"}"#;
pub(super) const RELEASE: &str = "27.3 (27C47) [Apple Silicon]";

pub(super) fn fixture() -> io::Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    fs::create_dir(home.join("bin"))?;
    fs::write(home.join("pin"), PIN)?;
    fs::write(home.join("installed"), "")?;
    fs::write(home.join("list"), RELEASE)?;
    for (name, script) in [
        (
            "brew",
            r#"
test "$*" = --prefix
echo brew >> "$HOME/log"
echo "${PREFIX:-$HOME}"
"#,
        ),
        (
            "xcodes",
            r#"
test "$NO_COLOR" = 1
echo "$*" >> "$HOME/log"
case "$1" in
  installed|list) /bin/cat "$HOME/$1" ;;
  install)
    IFS= read -r response || exit 24
    test "$response" = fixture-input || exit 25
    echo 'input received'
    if test -n "${FAIL_INSTALL:-}"; then exit 23; fi
    echo "${DOWNLOADED:-27.3 (27C47) [Universal]}" > "$HOME/installed" ;;
  *) exit 26 ;;
esac
"#,
        ),
        (
            "sudo",
            r#"
test "$1" = -n
echo "$*" >> "$HOME/log"
case "$2" in
  "$HOME/bin/xcodes")
    if test -n "${REFUSE:-}"; then exit 17; fi
    echo "${SELECTED:-27.3 (27C47) [Universal] (Selected)}" > "$HOME/installed" ;;
  /usr/bin/xcodebuild) test "$*" = '-n /usr/bin/xcodebuild -license accept' ;;
  *) exit 27 ;;
esac
"#,
        ),
    ] {
        let path = home.join("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{script}"))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(dir)
}
