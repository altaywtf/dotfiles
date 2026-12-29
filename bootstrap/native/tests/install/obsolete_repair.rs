//! Exercise the operator sequence in docs/software-updates.md in one persistent checkout.
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    os::unix::fs::{MetadataExt, symlink},
    path::Path,
    process::Command,
};

const SERVICE: &str = "dotfiles-software-update.service";
const MANAGER: &str = r#"
test "$1" = --user
unit="$HOME/.config/systemd/user/dotfiles-software-update.service"
case "$2" in
  show-environment|list-timers) ;;
  is-enabled) if test -f "$HOME/enabled"; then echo enabled; else echo disabled; exit 1; fi ;;
  is-active) if test -f "$HOME/enabled"; then echo active; else echo inactive; exit 3; fi ;;
  show)
    if test "$4" = NeedDaemonReload; then
      if /usr/bin/cmp -s "$unit" "$HOME/loaded"; then echo no; else echo yes; fi
    fi ;;
  set-environment) ;;
  daemon-reload) /bin/cp "$unit" "$HOME/loaded" ;;
  enable) echo "$*" >> "$HOME/enrollment"; : > "$HOME/enabled" ;;
  disable) echo "$*" >> "$HOME/enrollment"; /bin/rm -f "$HOME/enabled" ;;
  stop) echo "$*" >> "$HOME/enrollment" ;;
  *) echo "unexpected $*" >> "$HOME/enrollment"; exit 91 ;;
esac
"#;

#[test]
fn obsolete_job_after_failed_verified_upgrade() -> io::Result<()> {
    let cli = Path::new(env!("CARGO_BIN_EXE_dotfiles"));
    let digest = hex::encode(Sha256::digest(fs::read(cli)?));
    for enabled in [true, false] {
        repair(cli, &digest, enabled)?;
    }
    Ok(())
}

fn repair(cli: &Path, digest: &str, enabled: bool) -> io::Result<()> {
    let tmp = tempfile::Builder::new().prefix("old job ").tempdir()?;
    let home = tmp.path().canonicalize()?;
    let script = super::install_fixture(&home)?;
    let bin = home.join("bin");
    let origin = home.join("repo");
    let repo = home.join("persistent checkout");
    let profile = home.join(".config/dotfiles/profile");
    fs::create_dir_all(profile.parent().unwrap())?;
    fs::write(&profile, "devbox personal\n")?;
    // No system search path: a missing stub must never reach a host manager.
    for tool in [
        "sh",
        "git",
        "dirname",
        "readlink",
        "uname",
        "awk",
        "od",
        "tr",
        "sha256sum",
    ] {
        symlink(Path::new("/usr/bin").join(tool), bin.join(tool))?;
    }
    script("systemctl", MANAGER)?;
    script("loginctl", "echo yes")?;
    fs::rename(bin.join("mise"), bin.join("profile-mise"))?;
    script(
        "mise",
        r#"
case "$*" in
  'trust '*) test "$2" = "$PWD/mise.toml" ;;
  '--no-config where http:dotfiles-native['*) echo "$CLI_DIR" ;;
  '--no-config which chezmoi '*)
    if test -f "$HOME/fail-files"; then
      test ! -e maintenance/run.ts
      git rev-parse HEAD > "$HOME/failed-at"
    fi
    exec "$HOME/bin/profile-mise" "$@" ;;
  *) exec "$HOME/bin/profile-mise" "$@" ;;
esac
"#,
    )?;
    let git = |dir: &Path, args: &[&str]| {
        let out = Command::new("git")
            .current_dir(dir)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &bin)
            .env("GIT_ALLOW_PROTOCOL", "file")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.org",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let run = |args: &[&str], code: i32| -> io::Result<String> {
        let out = Command::new(repo.join("dotfiles"))
            .current_dir(&home)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &bin)
            .env("CLI_DIR", cli.parent().unwrap())
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("CODEX_HOME", home.join(".codex"))
            .args(args)
            .output()?;
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        assert!(!repo.join(".git/dotfiles-converge.lock").try_exists()?);
        assert!(!home.join(".dotfiles-profile.lock").try_exists()?);
        Ok(format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    };
    let source = origin.join("chezmoi/private_dot_config/systemd/user");
    fs::create_dir_all(&source)?;
    fs::create_dir_all(origin.join("bootstrap/native"))?;
    fs::create_dir(origin.join("maintenance"))?;
    for file in [
        "dotfiles",
        "bootstrap/native/launch.sh",
        "bootstrap/native/active",
        "chezmoi/.chezmoiignore.tmpl",
        "chezmoi/private_dot_config/systemd/user/dotfiles-software-update.timer",
    ] {
        fs::copy(Path::new("../..").join(file), origin.join(file))?;
    }
    fs::write(origin.join("mise.toml"), "")?;
    fs::write(origin.join("chezmoi/dot_scheduled"), "rendered")?;
    fs::write(origin.join("maintenance/run.ts"), "")?;
    let template = source.join(format!("{SERVICE}.tmpl"));
    fs::write(
        &template,
        r#"[Service]
ExecStart="node" "{{ .chezmoi.sourceDir | dir }}/maintenance/run.ts" software-update -- topgrade
"#,
    )?;
    git(&origin, &["init", "-b", "main"]);
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-m", "old job"]);
    git(&origin, &["branch", "verified"]);
    git(&home, &["clone", "repo", "persistent checkout"]);
    let old = git(&repo, &["rev-parse", "HEAD"]);
    git(&origin, &["rm", "maintenance/run.ts"]);
    fs::copy(
        Path::new("../../chezmoi/private_dot_config/systemd/user").join(format!("{SERVICE}.tmpl")),
        &template,
    )?;
    git(&origin, &["commit", "-am", "native job"]);
    let next = git(&origin, &["rev-parse", "HEAD"]);
    git(&origin, &["branch", "-f", "verified", &next]);
    git(
        &origin,
        &["commit", "--allow-empty", "-m", "not yet verified"],
    );
    // Supply only these two verified revisions to the real offline launcher.
    let arch = std::env::consts::ARCH;
    for revision in [&old, &next] {
        let cache = home.join(".cache/dotfiles/releases").join(revision);
        fs::create_dir_all(&cache)?;
        fs::write(
            cache.join(format!("Linux-{arch}.pin")),
            format!("1.2.3 {} {digest}\n", "0".repeat(64)),
        )?;
    }
    let unit = home.join(".config/systemd/user").join(SERVICE);
    let loaded = home.join("loaded");
    let enrollment = home.join("enrollment");
    let disabled = home.join(".local/state/dotfiles/updates/software-update.disabled");
    let runner = repo.join("maintenance/run.ts");
    run(&["files", "apply"], 0)?;
    assert!(runner.is_file());
    let legacy = fs::read_to_string(&unit)?;
    assert!(legacy.contains(runner.to_str().unwrap()));
    run(&["schedule", if enabled { "enable" } else { "disable" }], 0)?;
    assert_eq!(disabled.try_exists()?, !enabled);
    if enabled {
        assert_eq!(fs::read_to_string(&loaded)?, legacy);
    }
    fs::write(&enrollment, "")?;
    fs::write(home.join("fail-files"), "")?;
    let failure = run(&["converge"], 1)?;
    assert!(
        failure.contains("chezmoi apply failed") && failure.contains("dotfiles maintain failed"),
        "{failure}"
    );
    assert_eq!(fs::read_to_string(home.join("failed-at"))?.trim(), next);
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), next);
    assert!(!runner.try_exists()?);
    assert_eq!(fs::read_to_string(&unit)?, legacy);
    assert_eq!(disabled.try_exists()?, !enabled);
    assert!(repo.join("bootstrap/native/active").is_file());
    run(&["prepare"], 0)?;
    let report = run(&["schedule", "status"], 1)?;
    assert!(
        report.contains("maintenance/run.ts is missing")
            && report.contains("recover-an-older-schedule"),
        "{report}"
    );
    let was_enabled = report.contains("timer: enabled (active)");
    assert_eq!(was_enabled, enabled);
    if !enabled {
        assert!(report.contains("timer: disabled (inactive)"));
    }
    if was_enabled {
        assert!(run(&["schedule", "enable"], 1)?.contains("recover-an-older-schedule"));
        run(&["schedule", "disable"], 0)?;
    }
    let stopped = if enabled {
        "--user disable --now dotfiles-software-update.timer\n--user stop dotfiles-software-update.service\n"
    } else {
        ""
    };
    assert_eq!(fs::read_to_string(&enrollment)?, stopped);
    let preference = disabled.metadata()?.ino();
    fs::remove_file(home.join("fail-files"))?;
    assert!(run(&["maintain"], 0)?.contains("Applied devbox personal"));
    let repaired = fs::read_to_string(&unit)?;
    assert!(repaired.contains(&format!(
        "ExecStart=\"{}/dotfiles\" software-update -- ",
        repo.display()
    )));
    assert!(!repaired.contains("maintenance/run.ts"));
    fs::write(home.join("actions"), "")?;
    assert!(run(&["converge"], 0)?.contains(&next));
    assert!(fs::read_to_string(home.join("actions"))?.contains("apply-dotfiles\n"));
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), next);
    assert!(!runner.try_exists()?);
    assert_eq!(fs::read_to_string(&unit)?, repaired);
    assert_eq!(fs::read_to_string(&enrollment)?, stopped);
    assert_eq!(disabled.metadata()?.ino(), preference);
    assert!(run(&["schedule", "status"], 1)?.contains("timer: disabled (inactive)"));
    if was_enabled {
        run(&["schedule", "enable"], 0)?;
        assert!(run(&["schedule", "status"], 0)?.contains("timer: enabled (active)"));
        assert_eq!(fs::read_to_string(&loaded)?, repaired);
        assert_eq!(
            fs::read_to_string(&enrollment)?,
            format!("{stopped}--user enable --now dotfiles-software-update.timer\n")
        );
    }
    assert_eq!(disabled.try_exists()?, !enabled);
    assert_eq!(home.join("enabled").try_exists()?, enabled);
    assert!(!disabled.with_extension("pending").try_exists()?);
    assert_eq!(fs::read(profile)?, b"devbox personal\n");
    Ok(())
}
