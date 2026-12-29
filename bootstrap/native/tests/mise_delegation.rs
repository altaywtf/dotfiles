//! Characterize the CI pin before considering a change of file owner.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Output};

const CONFIG: &str = r#"
[dotfiles]
"~/copy" = { source = "source", mode = "copy", permissions = "0600" }
"~/link" = { source = "source", mode = "symlink" }
"~/private" = { permissions = "0700" }
"~/rendered" = { source = "template", mode = "template" }

[bootstrap.files."~/unrelated"]
content = "bootstrap ran"
"#;

fn mise(home: &Path, args: &[&str], code: i32) -> Output {
    let binary = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("mise"))
        .find(|path| path.is_file() && path.is_absolute())
        .expect("mise on PATH");
    let output = Command::new(binary)
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("MISE_TRUSTED_CONFIG_PATHS", home)
        .env("MISE_CONFIG_DIR", home.join("mise-config"))
        .env("MISE_STATE_DIR", home.join("state"))
        .env("MISE_OFFLINE", "1")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
    output
}

fn require_ci_pin(home: &Path) {
    let version = mise(home, &["--version"], 0);
    let workflow = include_str!("../../../.github/workflows/verify.yml");
    let pin = workflow
        .lines()
        .find_map(|line| line.trim().strip_prefix("MISE_VERSION: \"v"))
        .unwrap()
        .trim_end_matches('"');
    assert_eq!(
        String::from_utf8_lossy(&version.stdout)
            .split_whitespace()
            .next(),
        Some(pin)
    );
}

#[cfg(feature = "test-chezmoi")]
#[test]
#[ignore = "requires the exact CI mise release; see bootstrap/managed/README.md"]
fn static_preview_reports_drift_in_a_chezmoi_home() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    // Preserve the source paths relative to static.toml, outside the checkout's mise config.
    let home = root.join("bootstrap/managed");
    fs::create_dir_all(&home).unwrap();
    require_ci_pin(&home);
    let source = Path::new("../../chezmoi").canonicalize().unwrap();
    symlink(&source, root.join("chezmoi")).unwrap();
    let mut tx =
        dotfiles::Transaction::begin(&home, &["plan", "apply", "base"].map(String::from)).unwrap();
    tx.select_initial().unwrap();
    tx.apply_managed(&source, false).unwrap();
    fs::copy("../managed/static.toml", home.join("mise.toml")).unwrap();

    let preview = |expected: &[&str]| {
        let output = mise(&home, &["dot", "status", "--json"], 0);
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let files = json["files"].as_array().unwrap();
        assert_eq!(files.len(), 12);
        let mut drift = Vec::new();
        for file in files {
            assert!(matches!(
                file["mode"].as_str(),
                Some("permissions" | "copy")
            ));
            if file["state"] != "applied" {
                assert_eq!(file["state"], "differs", "{file}");
                drift.push(file["target"].as_str().unwrap());
            }
        }
        drift.sort_unstable();
        assert_eq!(drift, expected, "{files:?}");
        mise(
            &home,
            &["dot", "status", "--missing"],
            i32::from(!expected.is_empty()),
        );
        mise(&home, &["dot", "apply", "--dry-run"], 0);
    };
    preview(&[]);
    let ssh = home.join(".ssh");
    let profile = home.join(".zprofile");
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(&profile, "edited").unwrap();
    for _ in 0..2 {
        preview(&["~/.ssh", "~/.zprofile"]);
        assert_eq!(fs::read(&profile).unwrap(), b"edited");
        assert_eq!(ssh.metadata().unwrap().mode() & 0o777, 0o755);
    }

    let other = root.join("other");
    fs::rename(&ssh, &other).unwrap();
    symlink(&other, &ssh).unwrap();
    let config = other.join("config");
    let before = fs::read(&config).unwrap();
    fs::remove_file(&profile).unwrap();
    symlink(&config, &profile).unwrap();
    for _ in 0..2 {
        preview(&["~/.ssh", "~/.zprofile"]);
        assert_eq!(fs::read_link(&ssh).unwrap(), other);
        assert_eq!(fs::read_link(&profile).unwrap(), config);
        assert_eq!(fs::read(&config).unwrap(), before);
        assert_eq!(other.metadata().unwrap().mode() & 0o777, 0o755);
    }
}

#[test]
#[ignore = "requires the exact CI mise release; see bootstrap/managed/README.md"]
fn file_only_operations_and_conflicts() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    require_ci_pin(&home);

    let copy = home.join("copy");
    let link = home.join("link");
    let source = home.join("source");
    let rendered = home.join("rendered");
    let private = home.join("private");
    fs::write(home.join("mise.toml"), CONFIG).unwrap();
    fs::write(&source, "managed").unwrap();
    fs::write(home.join("template"), "{{ 1 + 1 }}").unwrap();
    fs::create_dir(&private).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o755)).unwrap();

    let dot = |args: &[&str], code| {
        let output = mise(&home, args, code);
        assert!(!home.join("unrelated").try_exists().unwrap());
        output
    };
    let status = dot(&["dot", "status", "--json"], 0);
    let json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(json["files"].as_array().unwrap().len(), 4);
    dot(&["dot", "apply", "--dry-run"], 0);
    assert!(!copy.exists() && !link.is_symlink() && !rendered.exists());
    assert_eq!(private.metadata().unwrap().mode() & 0o777, 0o755);
    dot(&["dot", "apply"], 0);
    let original = fs::File::open(&copy).unwrap();
    dot(&["dot", "apply"], 0);
    dot(&["dot", "status", "--missing"], 0);
    assert_eq!(
        copy.metadata().unwrap().ino(),
        original.metadata().unwrap().ino()
    );
    assert_eq!(copy.metadata().unwrap().mode() & 0o777, 0o600);
    assert_eq!(private.metadata().unwrap().mode() & 0o777, 0o700);
    assert_eq!(fs::read_to_string(&copy).unwrap(), "managed");
    assert_eq!(fs::read_to_string(&rendered).unwrap(), "2");
    assert_eq!(fs::read_link(&link).unwrap(), source);

    fs::write(&copy, "local edit").unwrap();
    dot(&["dot", "status", "--missing"], 1);
    let refusal = dot(&["dot", "apply"], 1);
    assert!(String::from_utf8_lossy(&refusal.stderr).contains("--yes"));
    assert_eq!(fs::read_to_string(&copy).unwrap(), "local edit");
    dot(&["dot", "apply", "--yes"], 0);
    assert_eq!(fs::read_to_string(&copy).unwrap(), "managed");

    fs::write(&rendered, "local edit").unwrap();
    dot(&["dot", "apply"], 0);
    assert_eq!(fs::read_to_string(&rendered).unwrap(), "2");

    let other = home.join("other");
    fs::write(&other, "untouched").unwrap();
    fs::remove_file(&link).unwrap();
    symlink(&other, &link).unwrap();
    dot(&["dot", "apply", "--dry-run"], 0);
    assert_eq!(fs::read_link(&link).unwrap(), other);
    dot(&["dot", "apply"], 0);
    assert_eq!(fs::read_link(&link).unwrap(), source);

    fs::remove_file(&copy).unwrap();
    symlink(&other, &copy).unwrap();
    dot(&["dot", "apply", "--yes"], 0);
    assert!(!copy.is_symlink());
    assert_eq!(fs::read_to_string(&copy).unwrap(), "managed");
    assert_eq!(fs::read_to_string(&other).unwrap(), "untouched");

    fs::remove_dir(&private).unwrap();
    let directory = home.join("directory");
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();
    symlink(&directory, &private).unwrap();
    dot(&["dot", "apply"], 0);
    assert_eq!(fs::read_link(&private).unwrap(), directory);
    assert_eq!(directory.metadata().unwrap().mode() & 0o777, 0o755);
    assert!(!home.join("state/dotfiles-backups").try_exists().unwrap());
    assert!(fs::read_dir(&home).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".backup.")
    }));

    // Positive control: the unrelated entry really is writable by its own command.
    mise(&home, &["bootstrap", "files", "apply", "--yes"], 0);
    assert_eq!(
        fs::read_to_string(home.join("unrelated")).unwrap(),
        "bootstrap ran"
    );
}
