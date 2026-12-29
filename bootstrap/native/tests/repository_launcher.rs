//! Exercise the candidate entry point with an offline pin for this test build.
#![cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Checkout {
    _root: tempfile::TempDir,
    home: PathBuf,
    caller: PathBuf,
    repo: PathBuf,
}

fn script(path: &Path, body: &str) -> io::Result<()> {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

impl Checkout {
    fn new() -> io::Result<Self> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let home = root.join("test home");
        let repo = root.join("new checkout");
        let caller = root.join("other directory");
        let native = repo.join("bootstrap/native");
        let cache = home.join(".cache/dotfiles/releases/v1.2.3");
        for dir in [
            &caller,
            &native,
            &cache,
            &home.join("bin"),
            &home.join(".config/dotfiles"),
        ] {
            fs::create_dir_all(dir)?;
        }
        fs::copy("../../dotfiles", repo.join("dotfiles"))?;
        for name in ["launch.sh", "release.sh"] {
            fs::copy(name, native.join(name))?;
        }
        fs::write(repo.join(".release-tag"), "v1.2.3\n")?;
        symlink(
            Path::new("../../chezmoi").canonicalize()?,
            repo.join("chezmoi"),
        )?;
        let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => "Linux-x86_64",
            ("linux", "aarch64") => "Linux-aarch64",
            ("macos", "aarch64") => "Darwin-arm64",
            _ => unreachable!(),
        };
        let cli = Path::new(env!("CARGO_BIN_EXE_dotfiles"));
        let digest = hex::encode(Sha256::digest(fs::read(cli)?));
        fs::write(
            cache.join(format!("{platform}.pin")),
            format!("1.2.3 {} {digest}\n", "0".repeat(64)),
        )?;
        script(&home.join("bin/curl"), "exit 98")?;
        script(
            &home.join("bin/mise"),
            r#"case "$*" in
  '--no-config where http:dotfiles-native['*) dirname "$CLI" ;;
  '--no-config install --force http:dotfiles-native['*) exit 23 ;;
  '--no-config which chezmoi --tool chezmoi@'*)
    printf '%s\n' "${MISE_ENV:-unset}" >> "$HOME/renderers"
    test -x "$HOME/preview" && echo "$HOME/preview" ;;
  '--no-config install chezmoi@'*) exit 29 ;;
  *) exit 97 ;;
esac"#,
        )?;
        Ok(Self {
            _root: tmp,
            home,
            repo,
            caller,
        })
    }
    fn run(&self, args: &[&str], code: i32) -> Output {
        let out = Command::new("/bin/sh")
            .arg(self.repo.join("dotfiles"))
            .args(args)
            .current_dir(&self.caller)
            .env_clear()
            .env("HOME", &self.home)
            .env("CLI", env!("CARGO_BIN_EXE_dotfiles"))
            .env("PATH", format!("{}/bin:/usr/bin:/bin", self.home.display()))
            .env("DOTFILES_PROFILE", "workstation")
            .env("MISE_OFFLINE", "1")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        out
    }
}

#[test]
fn prepare_and_maintain_stop_at_a_failed_cli_install() -> io::Result<()> {
    let c = Checkout::new()?;
    let cache = c.home.join(".cache/dotfiles/releases/v1.2.3");
    let pin = fs::read_dir(cache)?.next().unwrap()?.path();
    c.run(&["prepare"], 0);
    fs::write(&pin, "invalid\n")?;
    let failure = c.run(&["prepare"], 1);
    assert!(String::from_utf8_lossy(&failure.stderr).contains("invalid bootstrap pin"));
    let mismatched = format!("1.2.3 {} {}\n", "0".repeat(64), "1".repeat(64));
    fs::write(&pin, &mismatched)?;
    for action in ["prepare", "maintain"] {
        c.run(&[action], 23);
    }
    assert_eq!(fs::read_to_string(pin)?, mismatched);
    assert!(!c.home.join("renderers").try_exists()?);
    assert!(!c.home.join(".config/dotfiles/profile").try_exists()?);
    Ok(())
}

// On macOS doctor can discover the host's OpenCode desktop installation.
#[cfg(target_os = "linux")]
#[test]
fn agent_doctor_requires_the_exact_saved_selection() -> io::Result<()> {
    let c = Checkout::new()?;
    fs::create_dir(c.repo.join("agents"))?;
    fs::write(
        c.repo.join("agents/layers.json"),
        r#"{"base":{},"workstation":{},"devbox":{},"personal":{}}"#,
    )?;
    let marker = c.home.join(".config/dotfiles/profile");
    for (saved, expected, status) in [
        ("base personal", "base personal", 0),
        ("devbox personal", "devbox personal", 1),
        ("devbox personal", "devbox", 3),
        ("devbox personal", "base personal", 3),
    ] {
        fs::write(&marker, format!("{saved}\n"))?;
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o600))?;
        let out = c.run(
            &["agents", "doctor", "--profile", expected, "--json"],
            status,
        );
        let report: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        if saved == expected {
            assert_eq!(report["profile"], saved);
            assert_eq!(report["failed"], status);
            if status == 1 {
                // The profile matched. The isolated home has no OpenCode CLI.
                assert_eq!(report["findings"][0]["harness"], "opencode");
                assert_eq!(report["findings"][0]["detail"], "missing");
            }
        } else {
            assert!(report.get("profile").is_none());
            assert_eq!(report["failed"], 1);
        }
    }
    Ok(())
}

#[test]
fn launcher_validates_selection_before_renderer_and_resolves_sources_from_caller() -> io::Result<()>
{
    let c = Checkout::new()?;
    let marker = c.home.join(".config/dotfiles/profile");
    let log = c.home.join("renderers");
    for args in [
        &["unknown", "base"][..],
        &["apply", "unknown"],
        &["apply", "base personal"],
        &["apply", "--personal"],
        &["apply", "--managed"],
        &["apply", "--switch-profile"],
        &["apply", "agent", "--personal"],
        &["apply", "base", "--managed"],
        &["apply", "devbox", "--managed", "--personal"],
        &["apply", "devbox", "--personal", "--personal"],
        &["check", "base", "devbox"],
        &["diff", "devbox", "--switch-profile"],
        &["diff", "devbox", "--agent-source", "rules here"],
        &["apply", "devbox", "--agent-source"],
        &[
            "apply",
            "devbox",
            "--switch-profile",
            "--agent-source",
            "rules here",
        ],
    ] {
        assert!(c.run(args, 2).stdout.is_empty());
    }
    let unsupported = if cfg!(target_os = "linux") {
        [&["workstation"][..], &["workstation", "--personal"]]
    } else {
        [&["agent"][..], &["devbox", "--managed"]]
    };
    for args in unsupported {
        for action in ["diff", "apply"] {
            let out = c.run(&[&[action], args].concat(), 2);
            assert!(String::from_utf8_lossy(&out.stderr).contains("requires"));
        }
    }
    c.run(&["check", "base"], 3);
    assert!(!log.try_exists()?);
    for (source, dir) in [
        ("rules here", c.caller.join("rules here")),
        ("~/rules here", c.home.join("rules here")),
    ] {
        let args = ["apply", "devbox", "--agent-source", source];
        let missing = c.run(&args, 2);
        assert!(String::from_utf8_lossy(&missing.stderr).contains("existing directory"));
        assert!(!log.try_exists()?);
        fs::create_dir(dir)?;
        // A failing renderer lookup stops before any install step can run.
        let stopped = c.run(&args, 1);
        assert!(String::from_utf8_lossy(&stopped.stderr).contains("cannot install chezmoi@"));
        assert_eq!(fs::read_to_string(&log)?, "devbox\n");
        fs::remove_file(&log)?;
    }
    assert!(!marker.try_exists()?);
    fs::write(&marker, "devbox personal\n")?;
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o600))?;
    assert_eq!(c.run(&["profile"], 0).stdout, b"devbox personal\n");
    let mismatch = c.run(&["check", "devbox"], 3);
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("matching installed profile"));
    let switch = c.run(&["apply", "base"], 2);
    assert!(
        String::from_utf8_lossy(&switch.stderr).contains("./dotfiles apply base --switch-profile")
    );
    assert!(!log.try_exists()?);
    for args in [
        &["check"][..],
        &["check", "devbox", "--personal"],
        &["apply"],
    ] {
        c.run(args, 1);
    }
    assert_eq!(
        fs::read_to_string(&log)?,
        "devbox,personal\ndevbox,personal\ndevbox,personal\n"
    );
    fs::remove_file(&log)?;
    let guarded = c.run(&["apply", "base", "--switch-profile"], 1);
    assert!(String::from_utf8_lossy(&guarded.stderr).contains("exit status: 29"));
    assert_eq!(fs::read_to_string(&log)?, "base\n");
    assert!(
        !c.home
            .join(".config/dotfiles/profile.pending")
            .try_exists()?
    );
    fs::remove_file(&log)?;
    if cfg!(target_os = "linux") {
        fs::write(&marker, "devbox managed\n")?;
        c.run(&["check", "devbox", "--managed"], 1);
        assert_eq!(fs::read_to_string(&log)?, "devbox,managed\n");
        fs::remove_file(&log)?;
        fs::write(&marker, "devbox personal\n")?;
    }
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o666))?;
    c.run(&["apply"], 3);
    assert!(!log.try_exists()?);
    assert_eq!(fs::read_to_string(marker)?, "devbox personal\n");
    Ok(())
}

#[cfg(feature = "test-chezmoi")]
#[test]
fn launcher_previews_exact_role_and_managed_paths_without_publishing() -> io::Result<()> {
    let c = Checkout::new()?;
    let renderer = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|p| p.join("chezmoi"))
        .find(|p| p.is_file())
        .unwrap();
    symlink(renderer, c.home.join("bin/chezmoi"))?;
    script(
        &c.home.join("preview"),
        r#"test "$#" = 12
test "$1" = --source && test "$3" = --destination && test "$5" = --override-data || exit 90
test "$7" = --persistent-state
test "$9 ${10} ${11} ${12}" = '--force apply --dry-run --verbose'
printf '%s\n' "$2" "$4" "$6" > "$HOME/arguments"
exec chezmoi "$@""#,
    )?;
    let marker = c.home.join(".config/dotfiles/profile");
    for (name, flags) in [
        ("base", &[][..]),
        ("base personal", &["base", "--personal"]),
        ("devbox", &["devbox"]),
        ("devbox personal", &["devbox", "--personal"]),
        ("devbox managed", &["devbox", "--managed"]),
        ("workstation", &["workstation"]),
        ("workstation personal", &["workstation", "--personal"]),
    ] {
        let mac = cfg!(target_os = "macos");
        let workstation = name.starts_with("workstation");
        let managed = name == "devbox managed";
        if (workstation && !mac) || (managed && mac) {
            continue;
        }
        let devbox = name.starts_with("devbox");
        let personal = name.ends_with(" personal");
        let personal_host = personal && (devbox || workstation);
        let out = c.run(&[&["diff"], flags].concat(), 0);
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            text.starts_with(&format!("Per-user convergence steps for {name}:\n")),
            "{name}"
        );
        assert!(text.ends_with(&format!("Previewed {name}\n")));
        assert!(String::from_utf8_lossy(&out.stderr).contains("Preview excludes switch cleanup"));
        let args = fs::read_to_string(c.home.join("arguments"))?;
        let mut lines = args.lines();
        assert_eq!(
            Path::new(lines.next().unwrap()),
            c.repo.join("chezmoi").canonicalize()?
        );
        assert_eq!(Path::new(lines.next().unwrap()), c.home);
        let data: serde_json::Value = serde_json::from_str(lines.next().unwrap())?;
        assert_eq!(
            data,
            serde_json::json!({"temporarySource":false,"profile":{"agent":false,"devbox":devbox,"managed":managed,"personal":personal,"personalHost":personal_host,"workstation":workstation,"tailscale":personal_host || (devbox && !managed)}}),
            "{name}"
        );
        for section in ["[core]", "[gpg]", "[include]"] {
            assert!(
                text.lines().any(|line| line == format!("+{section}")),
                "{name} {section}"
            );
        }
        for (path, expected) in [
            (".gitconfig", true),
            (".config/mise/config.toml", true),
            (
                ".config/systemd/user/dotfiles-opencode.service",
                !mac && devbox && !managed,
            ),
            (
                ".config/systemd/user/dotfiles-software-update.timer",
                !mac && !managed,
            ),
            (
                "Library/LaunchAgents/local.dotfiles.opencode.plist",
                mac && personal_host,
            ),
        ] {
            assert_eq!(
                text.lines()
                    .any(|line| line.starts_with("+++ ") && line.ends_with(path)),
                expected,
                "{name} {path}"
            );
            assert!(!c.home.join(path).try_exists()?);
        }
        assert!(!marker.try_exists()?);
    }
    Ok(())
}
