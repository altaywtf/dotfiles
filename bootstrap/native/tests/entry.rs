use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::{fs, io};

const CLI: &str = env!("CARGO_BIN_EXE_dotfiles");

#[path = "support/script.rs"]
mod script;
#[path = "support/unsigned.rs"]
mod unsigned;

fn platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("Darwin-arm64"),
        ("linux", "aarch64") => Some("Linux-aarch64"),
        ("linux", "x86_64") => Some("Linux-x86_64"),
        _ => None,
    }
}

fn checkout(home: &Path, launch: &str) -> io::Result<()> {
    fs::create_dir_all(home.join("repo/bootstrap/native"))?;
    fs::write(
        home.join("repo/dotfiles"),
        include_str!("../../../dotfiles"),
    )?;
    fs::write(home.join("repo/bootstrap/native/launch.sh"), launch)?;
    fs::create_dir(home.join("bin"))?;
    for name in ["node", "pnpm", "cargo"] {
        symlink("forbidden", home.join("bin").join(name))?;
    }
    let trap = home.join("bin/forbidden");
    fs::write(
        &trap,
        "#!/bin/sh\necho \"$0\" >> \"$HOME/calls\"\nexit 99\n",
    )?;
    fs::set_permissions(trap, fs::Permissions::from_mode(0o755))
}

fn run(home: &Path, args: &[&str], code: i32) -> Output {
    let path = if home.join("bin/mise").exists() {
        format!("{}/bin:/usr/bin:/bin", home.display())
    } else {
        home.join("bin").display().to_string()
    };
    let out = Command::new("/bin/sh")
        .arg("repo/dotfiles")
        .args(args)
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("CLI", CLI)
        .env("MISE_OFFLINE", "1")
        .env("PATH", path)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
    assert!(!home.join("calls").exists());
    out
}

#[test]
fn help_needs_no_tools_and_prepare_only_verifies_the_cached_cli() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    checkout(&home, include_str!("../launch.sh"))?;
    for flag in ["-h", "--help"] {
        let out = run(&home, &[flag], 0);
        assert!(out.stdout.starts_with(b"Usage: ./dotfiles"));
        for name in ["agents doctor", "schedule", "transcripts", "hygiene"] {
            assert!(String::from_utf8_lossy(&out.stdout).contains(name));
        }
        assert!(out.stderr.is_empty());
        symlink("forbidden", home.join("bin/mise"))?;
        let with_mise = run(&home, &[flag], 0);
        assert_eq!(with_mise.stdout, out.stdout);
        assert!(with_mise.stderr.is_empty());
        fs::remove_file(home.join("bin/mise"))?;
        assert_eq!(fs::read_dir(&home)?.count(), 2);
        assert_eq!(fs::read_dir(home.join("repo"))?.count(), 2);
    }
    for (command, code) in [("prepare", 127), ("maintain", 127), ("check", 1)] {
        let failure = run(&home, &[command], code);
        assert!(String::from_utf8_lossy(&failure.stderr).contains("mise is required"));
    }

    Ok(())
}

#[test]
fn the_pin_file_alone_selects_and_authorizes_the_release() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let Some(platform) = platform() else {
        return Ok(());
    };
    checkout(&home, include_str!("../launch.sh"))?;
    let hash = hex::encode(Sha256::digest(fs::read(CLI)?));
    let repo = home.join("repo");
    let release = repo.join("bootstrap/native/release");
    // A source archive has no history, and a clone must not need any.
    symlink("forbidden", home.join("bin/git"))?;
    let curl = home.join("bin/curl");
    let zeros = "0".repeat(64);
    let download = format!(
        r#"#!/bin/sh
for url do :; done
base=https://github.com/altaywtf/dotfiles/releases/download
case "$url" in
  "$base/v1.2.3/{platform}.pin") echo '1.2.3 {zeros} {hash}' ;;
  "$base/v1.3.0/{platform}.pin") echo '1.3.0 {zeros} {hash}' ;;
  "$base/v1.4.0/{platform}.pin") echo '1.2.3 {zeros} {hash}' ;;
  *) exit 99 ;;
esac
"#
    );
    script::executable(&curl, "#!/bin/sh\nexit 98\n")?;
    script::executable(
        &home.join("bin/mise"),
        "#!/bin/sh\ncase \"$*\" in\n  '--no-config where http:dotfiles-native['*) echo \"$3\" >> \"$HOME/tools\"; dirname \"$CLI\";;\n  *) exit 99;;\nesac\n",
    )?;
    let cache = home.join(".cache/dotfiles/releases");
    for tag in ["", "main\n", "1.2.3\n", "v1.2.3/..\n", "v1.2.3\nv1.2.4\n"] {
        if tag.is_empty() {
            assert!(!release.try_exists()?);
        } else {
            fs::write(&release, tag)?;
        }
        let failure = run(&home, &["prepare"], 1);
        assert!(
            String::from_utf8_lossy(&failure.stderr).contains("Missing or invalid CLI release"),
            "{tag:?}"
        );
        assert!(!cache.try_exists()?);
    }
    fs::write(&release, "v1.2.3\n")?;

    // A failed first download must not publish even a syntactically valid pin.
    script::executable(&curl, &format!("{download}exit 22\n"))?;
    let updates = home.join(".local/state/dotfiles/updates");
    let receipt = updates.join("software-update.json");
    let alert = updates.join("software-update-alert.json");
    let payload = home.join("payload");
    let args = [
        "software-update",
        "--",
        "/bin/sh",
        "-c",
        "echo ran >> payload",
    ];
    let failed_slot = || {
        let failure = run(&home, &args, 22);
        assert!(failure.stdout.is_empty());
        assert!(!payload.try_exists().unwrap());
    };
    failed_slot();
    assert!(!receipt.try_exists()?);
    assert!(!alert.try_exists()?);
    fs::create_dir_all(&updates)?;
    let previous = br#"{"state":"finished","exitCode":7}"#;
    let notified = br#"{"failing":true}"#;
    fs::write(&receipt, previous)?;
    fs::write(&alert, notified)?;
    failed_slot();
    assert_eq!(fs::read(&receipt)?, previous);
    assert_eq!(fs::read(&alert)?, notified);
    assert!(fs::read_dir(cache.join("v1.2.3"))?.next().is_none());
    script::executable(&curl, &download)?;
    if cfg!(target_os = "macos") {
        let failure = run(&home, &args, 1);
        assert!(String::from_utf8_lossy(&failure.stderr).contains("Missing dotfiles.app"));
        assert!(!payload.try_exists()?);
        assert_eq!(fs::read(&receipt)?, previous);
        fs::write(
            repo.join("bootstrap/native/launch.sh"),
            unsigned::launcher(),
        )?;
    }
    run(&home, &args, 0);
    fs::write(
        repo.join("bootstrap/native/launch.sh"),
        include_str!("../launch.sh"),
    )?;
    assert_eq!(fs::read(&payload)?, b"ran\n");
    let retried: Value = serde_json::from_slice(&fs::read(&receipt)?)?;
    assert_eq!(retried["state"], "finished");
    assert_eq!(retried["exitCode"], 0);
    assert_eq!(retried["alert"], "not-configured");
    assert_eq!(fs::read(&alert)?, notified);
    let out = run(&home, &["prepare"], 0);
    assert!(out.stdout.is_empty() && out.stderr.is_empty());

    // Unreleased CLI source in the checkout neither blocks nor changes the release.
    fs::create_dir(repo.join("bootstrap/native/src"))?;
    fs::write(repo.join("bootstrap/native/src/main.rs"), "unreleased")?;
    let tools = home.join("tools");
    let selected = || -> io::Result<String> {
        fs::write(&tools, "")?;
        run(&home, &["prepare"], 0);
        fs::read_to_string(&tools)
    };
    assert!(selected()?.ends_with("]@1.2.3\n"));
    fs::write(&release, "v1.3.0\n")?;
    assert!(selected()?.contains("/v1.3.0/"));

    // Each release stays authorized, so stepping back works without a network.
    fs::remove_file(&curl)?;
    symlink("forbidden", &curl)?;
    fs::write(&release, "v1.2.3\n")?;
    assert!(selected()?.contains("/v1.2.3/"));
    let usage = run(&home, &["schedule", "invalid"], 2);
    assert!(String::from_utf8_lossy(&usage.stderr).contains("Usage: ./dotfiles schedule"));

    // A pin for another release never authorizes the selected one.
    let cached = cache.join(format!("v1.2.3/{platform}.pin"));
    fs::write(
        &cached,
        fs::read_to_string(&cached)?.replace("1.2.3", "1.2.4"),
    )?;
    let failure = run(&home, &["prepare"], 1);
    assert!(String::from_utf8_lossy(&failure.stderr).contains("does not match v1.2.3"));
    fs::remove_file(&curl)?;
    script::executable(&curl, &download)?;
    fs::write(&release, "v1.4.0\n")?;
    let failure = run(&home, &["prepare"], 1);
    assert!(String::from_utf8_lossy(&failure.stderr).contains("does not match v1.4.0"));
    assert!(fs::read_dir(cache.join("v1.4.0"))?.next().is_none());
    Ok(())
}

// The real launcher, mise and archive with a local release source.
// Callers publish the pin themselves so they can also exercise a missing one.
struct Mirror {
    platform: &'static str,
    published: PathBuf,
    pin: String,
}

impl Mirror {
    fn new(home: &Path) -> io::Result<Option<Self>> {
        let Some(platform) = platform() else {
            return Ok(None);
        };
        // Keep launch.sh's normal cache path: a file:// base bypasses pin resolution.
        let launch = unsigned::launcher()
            .replace("\"$base/", "\"file://$HOME/mirror/")
            .replace("'=https'", "'=file'");
        assert!(!launch.contains("$base/"));
        checkout(home, &launch)?;
        let repo = home.join("repo");
        fs::write(repo.join("bootstrap/native/release"), "v1.2.3\n")?;
        let mise = Command::new("/bin/sh")
            .args(["-c", "command -v mise"])
            .output()?;
        assert!(mise.status.success());
        symlink(
            String::from_utf8(mise.stdout).unwrap().trim(),
            home.join("bin/mise"),
        )?;
        let mirror = home.join("mirror/v1.2.3");
        fs::create_dir_all(&mirror)?;
        let archive = mirror.join(format!("dotfiles-{platform}.tar.gz"));
        assert!(
            Command::new("tar")
                .env("COPYFILE_DISABLE", "1")
                .current_dir(Path::new(CLI).parent().unwrap())
                .args(["-czf"])
                .arg(&archive)
                .arg("dotfiles")
                .status()?
                .success()
        );
        let pin = format!(
            "1.2.3 {} {}\n",
            hex::encode(Sha256::digest(fs::read(&archive)?)),
            hex::encode(Sha256::digest(fs::read(CLI)?))
        );
        let published = mirror.join(format!("{platform}.pin"));
        Ok(Some(Self {
            platform,
            published,
            pin,
        }))
    }
}

// Cache the release, then withdraw it so later calls cannot fetch it again.
fn installed(home: &Path) -> io::Result<bool> {
    let Some(mirror) = Mirror::new(home)? else {
        return Ok(false);
    };
    fs::write(mirror.published, mirror.pin)?;
    run(home, &["prepare"], 0);
    fs::remove_dir_all(home.join("mirror"))?;
    Ok(true)
}

#[test]
fn cli_path_prints_only_a_verified_cli_and_never_installs_one() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let Some(Mirror {
        platform,
        published,
        pin,
    }) = Mirror::new(&home)?
    else {
        return Ok(());
    };
    // The release can be downloaded throughout, so only the command itself
    // keeps it from being installed.
    fs::write(&published, &pin)?;
    let cache = home.join(".cache/dotfiles/releases/v1.2.3");
    let installs = home.join(".local/share/mise/installs");
    let refused = || {
        let out = run(&home, &["cli-path"], 1);
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("./dotfiles prepare"));
    };
    refused();
    assert!(!cache.try_exists()? && !installs.try_exists()?);

    run(&home, &["prepare"], 0);
    let out = run(&home, &["cli-path"], 0);
    assert!(out.stderr.is_empty());
    let path = String::from_utf8(out.stdout).unwrap();
    let cli = Path::new(path.strip_suffix('\n').unwrap());
    assert!(cli.is_absolute() && !path.trim_end().contains('\n'));
    assert_eq!(fs::read(cli)?, fs::read(CLI)?);
    let usage = run(&home, &["cli-path", "extra"], 2);
    assert!(usage.stdout.is_empty());

    // The path works with another HOME, where the launcher finds no CLI.
    let other = home.join("other");
    fs::create_dir(&other)?;
    let out = Command::new(cli)
        .arg("profile")
        .env("HOME", &other)
        .output()?;
    assert_eq!(out.status.code(), Some(3), "{out:?}");

    let original = fs::read(cli)?;
    let moved = cli.with_extension("moved");
    fs::rename(cli, &moved)?;
    let changed = [&original[..], b"changed"].concat();
    for content in [None, Some(&changed), Some(&original)] {
        if let Some(content) = content {
            fs::write(cli, content)?;
            // The last copy has the right bytes but is not executable.
            let mode = if content == &changed { 0o755 } else { 0o644 };
            fs::set_permissions(cli, fs::Permissions::from_mode(mode))?;
        }
        refused();
        assert_eq!(fs::read(cli).ok().as_ref(), content);
    }
    fs::remove_file(cli)?;
    symlink(&moved, cli)?;
    refused();
    fs::remove_file(cli)?;
    fs::rename(&moved, cli)?;
    run(&home, &["cli-path"], 0);

    let cached = cache.join(format!("{platform}.pin"));
    for content in ["", "1.2.3 short short\n", &pin.replace("1.2.3", "1.2.4")] {
        fs::write(&cached, content)?;
        assert!(run(&home, &["cli-path"], 1).stdout.is_empty());
    }
    fs::remove_file(&cached)?;
    refused();
    assert!(!cached.try_exists()?);
    Ok(())
}

#[test]
fn schedule_retries_a_missing_release_pin_through_the_launcher() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let Some(Mirror {
        platform,
        published,
        pin,
    }) = Mirror::new(&home)?
    else {
        return Ok(());
    };
    for (name, reply) in [
        (
            "systemctl",
            "if test \"$4\" = NeedDaemonReload; then echo no; fi",
        ),
        ("loginctl", "echo yes"),
        ("launchctl", "echo 'state = waiting'"),
    ] {
        let path = home.join("bin").join(name);
        fs::write(
            &path,
            format!("#!/bin/sh\necho \"$0 $*\" >> \"$HOME/probes\"\n{reply}\n"),
        )?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    let cache = home.join(".cache/dotfiles/releases/v1.2.3");
    let probes = home.join("probes");
    let args = ["schedule", "status"];
    let miss = run(&home, &args, 37);
    assert!(miss.stdout.is_empty());
    assert!(String::from_utf8_lossy(&miss.stderr).contains(&format!("{platform}.pin")));
    assert!(fs::read_dir(&cache)?.next().is_none());
    assert!(!probes.try_exists()?);
    fs::write(&published, &pin)?;
    let retry = run(&home, &args, 0);
    assert_eq!(
        fs::read_to_string(cache.join(format!("{platform}.pin")))?,
        pin
    );
    let calls = fs::read(&probes)?;
    assert!(!calls.is_empty());
    fs::remove_file(&probes)?;
    fs::remove_file(&published)?;
    let cached = run(&home, &args, 0);
    assert_eq!(cached.stdout, retry.stdout);
    assert_eq!(fs::read(&probes)?, calls);
    Ok(())
}

#[test]
fn only_a_launched_update_replaces_the_previous_receipt() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let Some(mirror) = Mirror::new(&home)? else {
        return Ok(());
    };
    let receipt = home.join(".local/state/dotfiles/updates/software-update.json");
    fs::create_dir_all(receipt.parent().unwrap())?;
    let old = json!({
        "version": 1, "job": "software-update", "state": "finished", "exitCode": 0,
        "startedAt": "2000-01-01T00:00:00Z", "finishedAt": "2000-01-01T00:01:00Z"
    });
    fs::write(&receipt, old.to_string())?;
    let read = || -> io::Result<Value> { Ok(serde_json::from_slice(&fs::read(&receipt)?)?) };
    script::executable(
        &home.join("child"),
        "#!/bin/sh\nprintf '%s\\0' \"$@\" >> \"$HOME/arguments\"\nexit \"$1\"\n",
    )?;
    let update = |status: &str, code| {
        run(
            &home,
            &["software-update", "--", "./child", status, "two words", ""],
            code,
        )
    };
    update("0", 37);
    assert_eq!(read()?, old);
    let args = home.join("arguments");
    assert!(!args.try_exists()?);
    fs::write(mirror.published, mirror.pin)?;
    let mut expected = String::new();
    for code in [23, 0] {
        if code == 0 {
            fs::remove_dir_all(home.join("mirror"))?;
        }
        update(&code.to_string(), code);
        expected.push_str(&format!("{code}\0two words\0\0"));
        assert_eq!(fs::read_to_string(&args)?, expected);
        let report = read()?;
        assert_eq!(report["version"], 1);
        assert_eq!(report["job"], "software-update");
        assert_eq!(report["exitCode"], code);
        assert_eq!(report["state"], "finished");
        for field in ["startedAt", "finishedAt"] {
            assert!(report[field].is_string());
            assert_ne!(report[field], old[field]);
        }
    }
    Ok(())
}

#[test]
fn cached_identity_plan_and_apply_preserve_json_and_status() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    if !installed(&home)? {
        return Ok(());
    }
    let call = |action: &str, code, status: &str| -> io::Result<Value> {
        let out = run(&home, &["identity", action, "--json"], code);
        assert!(out.stderr.is_empty(), "{out:?}");
        let report: Value = serde_json::from_slice(&out.stdout)?;
        assert_eq!(report["status"], status, "{action}");
        Ok(report)
    };
    let failed = call("plan", 1, "failed")?;
    assert_eq!(failed["completed"], json!([]));
    assert!(failed["error"].is_string());
    fs::write(
        home.join("input.toml"),
        r#"[principal]
kind="application"
name="example-app"
email="123+example-app[bot]@users.noreply.github.com"
[github]
provider="gh-app-auth"
app_id=1
[[github.installations]]
account="example"
id=2
patterns=["github.com/example/project"]
[git]
transport="https"
signing="github-api"
"#,
    )?;
    let init = ["identity", "init", "--from", "input.toml", "--json"];
    run(&home, &init, 0);
    let key = home.join(".config/gh/extensions/gh-app-auth/keys/example-app.pem");
    fs::create_dir_all(key.parent().unwrap())?;
    fs::write(&key, "synthetic")?;
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600))?;
    let helper = home.join(".local/share/gh/extensions/gh-app-auth/gh-app-auth");
    fs::create_dir_all(helper.parent().unwrap())?;
    script::executable(&helper, "#!/bin/sh\nexit 0\n")?;

    let plan = call("plan", 0, "changes_required")?;
    assert!(!plan["planned"].as_array().unwrap().is_empty());
    assert_eq!(plan["completed"], json!([]));
    for completed in [&plan["planned"], &json!([])] {
        let applied = call("apply", 0, "ready")?;
        assert_eq!(&applied["completed"], completed);
        assert_eq!(applied["planned"], json!([]));
        assert_eq!(applied["pending"], json!([]));
    }
    Ok(())
}

#[test]
fn cached_doctor_reports_profile_and_connection_status() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    if !installed(&home)? {
        return Ok(());
    }
    fs::create_dir_all(home.join("repo/agents"))?;
    fs::write(
        home.join("repo/agents/layers.json"),
        r#"{"base":{},"workstation":{},"devbox":{},"personal":{}}"#,
    )?;
    let doctor = |code| -> io::Result<Value> {
        let out = run(&home, &["agents", "doctor", "--json"], code);
        assert!(out.stderr.is_empty(), "{out:?}");
        Ok(serde_json::from_slice(&out.stdout)?)
    };
    assert_eq!(doctor(3)?["failed"], 1);
    fs::create_dir_all(home.join(".config/dotfiles"))?;
    fs::write(home.join(".config/dotfiles/profile"), "devbox personal\n")?;
    // The minimal scheduler PATH has no OpenCode CLI, required on a devbox.
    let report = doctor(1)?;
    assert_eq!(report["profile"], "devbox personal");
    assert_eq!(report["failed"], 1);
    let findings = report["findings"].as_array().unwrap();
    assert!(findings.iter().any(|f| {
        f["harness"] == "opencode" && f["check"] == "installation" && f["status"] == "failed"
    }));
    assert!(findings.iter().all(|f| {
        f["harness"].is_string() && f["check"].is_string() && f["status"].is_string()
    }));
    assert_eq!(
        report["unverified"],
        findings.iter().filter(|f| f["status"] == "unknown").count()
    );
    Ok(())
}

#[test]
#[cfg(target_os = "linux")]
fn cached_agent_commands_keep_changes_apart_from_diagnostics() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    if !installed(&home)? {
        return Ok(());
    }
    let repo = home.join("repo");
    fs::copy("../agent.json", repo.join("bootstrap/agent.json"))?;
    symlink(
        Path::new("../../chezmoi").canonicalize()?,
        repo.join("chezmoi"),
    )?;
    // The launcher keeps the real mise. Only runtime installs are simulated.
    fs::create_dir(home.join("real"))?;
    fs::rename(home.join("bin/mise"), home.join("real/mise"))?;
    script::executable(
        &home.join("bin/mise"),
        r#"#!/bin/sh
set -eu
if test "$1" = --no-config; then exec "$HOME/real/mise" "$@"; fi
data="$HOME/.local/share/mise"
fixture() {
    mkdir -p "${1%/*}"
    printf '#!/bin/sh\necho "%s"\n' "$2" > "$1"
    chmod 755 "$1"
}
echo 'installer progress' >&2
spec=${2-}
version=${spec##*@}
case "$*" in
    'install github:anomalyco/tear@'*)
        fixture "$data/installs/github-anomalyco-tear/$version/tear" "tear $version" ;;
    'install node@'*)
        fixture "$data/installs/node/$version/bin/node" "v$version"
        cp "$HOME/real/npm" "$data/installs/node/$version/bin/npm" ;;
    reshim)
        mkdir -p "$data/shims"
        for name in node pnpm summarize tear; do : > "$data/shims/$name"; done ;;
    *) exit 97 ;;
esac
"#,
    )?;
    script::executable(
        &home.join("real/npm"),
        r#"#!/bin/sh
set -eu
test "$1 $2" = 'install --global'
name=${3%@*}
root=${0%/bin/npm}
mkdir -p "$root/lib/node_modules/$name"
printf '{"version":"%s"}\n' "${3##*@}" > "$root/lib/node_modules/$name/package.json"
: > "$root/bin/${name##*/}"
"#,
    )?;
    let call = |action: &str, code| -> io::Result<(Value, String)> {
        let out = run(&home, &[action, "agent"], code);
        let report: Value = serde_json::from_slice(&out.stdout)?;
        assert!(
            report["changes"]
                .as_array()
                .unwrap()
                .iter()
                .all(Value::is_string),
            "{action}"
        );
        let stderr = String::from_utf8(out.stderr).unwrap();
        Ok((report["changes"].clone(), stderr))
    };
    // The public profile commands inspect the account before dispatching
    // to the agent installer. A rejected profile has no changes report.
    let reject = |action, code| {
        let out = run(&home, &[action, "agent"], code);
        assert!(out.stdout.is_empty() && !out.stderr.is_empty());
    };
    reject("check", 3);
    let current = (json!([]), String::new());
    let (planned, stderr) = call("diff", 0)?;
    assert_ne!(planned, json!([]));
    assert_eq!(stderr, "");
    let (applied, stderr) = call("apply", 0)?;
    assert_eq!(applied, planned);
    assert!(stderr.contains("installer progress"));
    assert_eq!(call("check", 0)?, current);

    fs::remove_file(home.join(".config/mise/config.toml"))?;
    let (drift, stderr) = call("check", 1)?;
    assert_ne!(drift, json!([]));
    assert!(!stderr.is_empty());
    assert_eq!(call("apply", 0)?.0, drift);
    assert_eq!(call("check", 0)?, current);

    let lock = home.join(".dotfiles-profile.lock");
    fs::create_dir(&lock)?;
    reject("diff", 3);
    reject("apply", 1);
    reject("check", 3);
    fs::remove_dir(lock)?;
    let profile = home.join(".config/dotfiles/profile");
    for (saved, codes) in [("devbox personal\n", [2, 2, 3]), ("invalid\n", [3, 3, 3])] {
        fs::write(&profile, saved)?;
        for (action, code) in ["diff", "apply", "check"].into_iter().zip(codes) {
            reject(action, code);
            assert_eq!(fs::read_to_string(&profile)?, saved);
        }
    }
    Ok(())
}

#[test]
fn check_profile_rejects_missing_mismatched_and_invalid_selections() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    checkout(&home, "exec \"$CLI\" \"$@\"\n")?;
    symlink("forbidden", home.join("bin/mise"))?;
    let marker = home.join(".config/dotfiles/profile");
    let saved = || -> io::Result<_> {
        if !marker.try_exists()? {
            return Ok(None);
        }
        let metadata = fs::metadata(&marker)?;
        Ok(Some((
            fs::read(&marker)?,
            metadata.ino(),
            metadata.modified()?,
        )))
    };
    let reject = |name: &str, code, message: &str| -> io::Result<()> {
        let before = saved()?;
        let out = run(&home, &["check", "--profile", name], code);
        assert!(out.stdout.is_empty());
        assert_eq!(String::from_utf8_lossy(&out.stderr).trim(), message);
        assert_eq!(saved()?, before);
        assert!(!marker.with_file_name("profile.pending").try_exists()?);
        assert!(!home.join(".dotfiles-profile.lock").try_exists()?);
        Ok(())
    };
    let mismatch = "Expected a matching installed profile";
    reject("base", 3, mismatch)?;
    fs::create_dir_all(marker.parent().unwrap())?;
    fs::write(&marker, "base personal\n")?;
    reject("base", 3, mismatch)?;
    reject("devbox personal", 3, mismatch)?;
    for name in ["", "unknown", "base --personal", "base --switch-profile"] {
        reject(name, 2, "Invalid profile")?;
    }
    Ok(())
}

#[test]
fn profile_flags_and_identity_json_survive_dispatch() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    checkout(&home, "exec \"$CLI\" \"$@\"\n")?;
    symlink("forbidden", home.join("bin/mise"))?;
    for args in [
        &["prepare", "base"][..],
        &["maintain", "--personal"],
        &["diff", "base", "--switch-profile"],
        &["check", "--agent-source", "dir"],
        &["apply", "--agent-source", ""],
        &["apply", "--agent-source", "--personal"],
        &["--personal", "apply", "base", "--personal"],
        &["--managed", "check", "devbox", "--personal"],
        &["--agent-source", "apply", "base"],
    ] {
        assert!(run(&home, args, 2).stdout.is_empty());
    }
    let check = run(&home, &["check", "base", "--personal"], 3);
    assert_eq!(run(&home, &["--personal", "check", "base"], 3), check);
    fs::write(
        home.join("my input.toml"),
        "[principal]\nname='Example'\nemail='example@example.org'\n",
    )?;
    for (file, code, status) in [
        ("missing", 1, "failed"),
        ("my input.toml", 0, "initialized"),
    ] {
        let out = run(&home, &["identity", "init", "--from", file, "--json"], code);
        assert!(out.stderr.is_empty());
        let report: Value = serde_json::from_slice(&out.stdout)?;
        assert_eq!(report["status"], status);
        if code == 0 {
            assert_eq!(
                report["manifest"],
                json!(home.join(".config/dotfiles/identity.toml"))
            );
            assert_eq!(report["completed"], json!(["manifest.create"]));
        } else {
            assert_eq!(report["completed"], json!([]));
            assert!(report["error"].is_string());
        }
    }
    Ok(())
}

#[test]
fn cached_transcripts_advertise_verified_runs_without_enrolling() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    if !installed(&home)? {
        return Ok(());
    }
    let help = run(&home, &["transcripts", "--help"], 0);
    assert!(help.stderr.is_empty());
    let usage = String::from_utf8_lossy(&help.stdout);
    for line in [
        "dotfiles transcripts --scheduled --verify",
        "dotfiles transcripts --enroll [--discover-history]",
    ] {
        assert!(usage.lines().any(|s| s.trim() == line), "{usage}");
    }
    for args in [
        &["transcripts", "--scheduled"][..],
        &["transcripts", "--scheduled", "--history"],
    ] {
        assert!(run(&home, args, 0).stderr.is_empty());
    }
    let disabled = run(&home, &["transcripts", "--scheduled", "--verify"], 1);
    assert!(String::from_utf8_lossy(&disabled.stderr).contains("disabled"));
    assert!(disabled.stdout.is_empty());
    run(&home, &["transcripts", "--verify"], 2);
    run(&home, &["transcripts", "--enroll"], 1);
    assert!(!home.join(".local/state/dotfiles/transcripts").exists());
    Ok(())
}

#[test]
fn maintenance_dispatch_needs_no_checkout_packages() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    checkout(&home, "PATH=\"$HOME/bin\" exec \"$CLI\" \"$@\"\n")?;
    symlink("forbidden", home.join("bin/mise"))?;
    for args in [
        &["transcripts", "--scheduled"][..],
        &["transcripts", "--scheduled", "--history"],
    ] {
        assert!(run(&home, args, 0).stderr.is_empty());
    }
    assert!(!home.join(".local/state/dotfiles/transcripts").exists());
    assert!(
        run(&home, &["schedule", "invalid"], 2)
            .stderr
            .starts_with(b"Usage:")
    );
    let report = run(&home, &["agents", "doctor", "--json"], 3);
    assert!(report.stderr.is_empty());
    let error: Value = serde_json::from_slice(&report.stdout)?;
    assert_eq!(error["failed"], 1);
    fs::create_dir_all(home.join(".config/dotfiles"))?;
    fs::write(home.join(".config/dotfiles/profile"), "base\n")?;
    fs::create_dir(home.join("repo/agents"))?;
    fs::write(
        home.join("repo/agents/layers.json"),
        r#"{"base":{},"workstation":{},"devbox":{},"personal":{}}"#,
    )?;
    let report = run(&home, &["agents", "doctor", "--json"], 0);
    let result: Value = serde_json::from_slice(&report.stdout)?;
    assert_eq!(result["profile"], "base");
    assert_eq!(result["failed"], 0);
    assert_eq!(result["unverified"], 2);
    Ok(())
}

#[test]
fn scheduled_launcher_preserves_child_arguments_and_records_its_status() -> io::Result<()> {
    let tmp = tempfile::Builder::new()
        .prefix("scheduled user ")
        .tempdir()?;
    let home = tmp.path().canonicalize()?;
    checkout(&home, "exec \"$CLI\" \"$@\"\n")?;
    symlink("forbidden", home.join("bin/mise"))?;
    let task = home.join("installed task");
    fs::write(
        &task,
        "#!/bin/sh\nprintf '%s\\0' \"$PWD\" \"$HOME\" \"$@\" > \"$HOME/args\"\nexit 23\n",
    )?;
    fs::set_permissions(task, fs::Permissions::from_mode(0o755))?;
    run(
        &home,
        &[
            "software-update",
            "--",
            "./installed task",
            "",
            "two words",
            "$HOME",
            "--",
        ],
        23,
    );
    assert_eq!(
        fs::read(home.join("args"))?,
        format!("{0}\0{0}\0\0two words\0$HOME\0--\0", home.display()).as_bytes()
    );
    let receipt: Value = serde_json::from_slice(&fs::read(
        home.join(".local/state/dotfiles/updates/software-update.json"),
    )?)?;
    assert_eq!(receipt["exitCode"], 23);
    assert_eq!(receipt["state"], "finished");
    Ok(())
}

#[test]
fn checkout_commands_resolve_source_arguments_and_preserve_supervised_cwd() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    checkout(&home, "pwd -P\nprintf '%s\\n' \"$@\"\nexit 41\n")?;
    symlink("forbidden", home.join("bin/mise"))?;
    let cwd = home.display();
    let schedule = run(&home, &["schedule", "run"], 41);
    assert_eq!(
        schedule.stdout,
        format!("{cwd}/repo\nschedule\nrun\n").as_bytes()
    );
    for source in ["private files", "apply", "~/private", "~", "/absolute"] {
        let expected = if source.starts_with(['~', '/']) {
            source.to_owned()
        } else {
            format!("{cwd}/{source}")
        };
        for args in [
            ["--agent-source", source, "--personal", "apply", "base"],
            ["apply", "--agent-source", source, "--personal", "base"],
        ] {
            let out = run(&home, &args, 41);
            assert_eq!(
                out.stdout,
                format!("{cwd}/repo\napply\n--agent-source\n{expected}\n--personal\nbase\n")
                    .as_bytes()
            );
        }
    }
    let out = run(&home, &["software-update", "--", "./task", "one two"], 41);
    assert_eq!(
        out.stdout,
        format!("{cwd}\nsoftware-update\n--\n./task\none two\n").as_bytes()
    );
    Ok(())
}
