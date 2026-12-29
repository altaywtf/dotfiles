#![cfg(unix)]

use dotfiles::Transaction;
use std::{env, fs, io, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn doctor_discards_caller_activation() -> io::Result<()> {
    // Exercise the real environment reader without mutating the test runner's environment.
    if env::var_os("DOTFILES_PROBE_FIXTURE").is_none() {
        for explicit in [true, false] {
            let tmp = tempfile::tempdir()?;
            let home = tmp.path().canonicalize()?;
            let zsh = home.join("zsh");
            fs::write(
                &zsh,
                r#"#!/bin/sh
set -eu
[ "$2" = 'mise doctor' ] || exit 99
[ "$ZDOTDIR" = "${0%/*}/zdot" ]
[ "$XDG_CONFIG_HOME" = "${0%/*}/xdg" ]
[ "$MISE_CONFIG_DIR" = "${0%/*}/mise" ]
[ "$MISE_ENV" = base ]
[ -z "${MISE_SHELL-}${__MISE_SESSION-}${__MISE_ORIG_PATH-}${__MISE_ZSH_ACTIVATE_PATH-}" ]
[ -z "${NODE_PATH-}${NODE_OPTIONS-}${npm_config_prefix-}${PNPM_HOME-}" ]
case "$PATH" in
  *"${0%/*}/activated"*) exit 10 ;;
  */usr/bin:/bin:/usr/sbin:/sbin) ;;
  *) exit 11 ;;
esac
echo "$*" >> "$HOME/clean"
if [ -f "$HOME/warn" ]; then echo 'mise tool paths are not first in PATH'; fi
[ ! -f "$HOME/fail$1" ]
"#,
            )?;
            fs::set_permissions(&zsh, fs::Permissions::from_mode(0o700))?;
            let mut child = Command::new(env::current_exe()?);
            child
                .env_clear()
                .current_dir(&home)
                .env("DOTFILES_PROBE_FIXTURE", "1")
                .env("HOME", &home)
                .env("ZDOTDIR", home.join("zdot"))
                .env("XDG_CONFIG_HOME", home.join("xdg"))
                .env("MISE_CONFIG_DIR", home.join("mise"))
                .env("MISE_ENV", "workstation")
                .env("MISE_SHELL", "zsh")
                .env("__MISE_SESSION", "active")
                .env("__MISE_ORIG_PATH", "/usr/local/bin")
                .env("__MISE_ZSH_ACTIVATE_PATH", home.join("activated"))
                .env("NODE_PATH", home.join("node_modules"))
                .env("NODE_OPTIONS", "--no-warnings")
                .env("npm_config_prefix", home.join("npm"))
                .env("PNPM_HOME", home.join("pnpm"))
                .env(
                    "PATH",
                    env::join_paths([home.join("activated"), "/usr/bin".into(), "/bin".into()])
                        .unwrap(),
                );
            if explicit {
                child.env("DOTFILES_ZSH_BIN", &zsh).env("SHELL", "/bin/sh");
            } else {
                child.env("SHELL", &zsh);
            }
            let output = child.output()?;
            assert!(output.status.success(), "explicit={explicit}: {output:?}");
        }
        return Ok(());
    }

    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let mut tx = Transaction::begin(&home, &["plan", "apply", "base"].map(String::from))?;
    tx.select_initial()?;
    let failure = || tx.check_shell().unwrap_err().to_string();
    fs::write(home.join("warn"), "")?;
    assert_eq!(failure(), "mise tool paths are not first in PATH (-lic)");
    fs::write(home.join("fail-lic"), "")?;
    assert_eq!(failure(), "mise tool paths are not first in PATH (-lic)");
    fs::remove_file(home.join("warn"))?;
    fs::remove_file(home.join("fail-lic"))?;
    fs::write(home.join("fail-ic"), "")?;
    assert_eq!(failure(), "zsh -ic failed: mise doctor");
    fs::remove_file(home.join("fail-ic"))?;
    // Stop at the first unrelated probe after both doctor invocations succeed.
    assert!(failure().contains("COLORTERM"));
    let calls = fs::read_to_string(home.join("clean"))?;
    let login = "-lic mise doctor";
    let interactive = "-ic mise doctor";
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        [login, login, login, interactive, login, interactive]
    );
    Ok(())
}
