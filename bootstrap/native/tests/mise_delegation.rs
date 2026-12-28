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
        .env("MISE_STATE_DIR", home.join("state"))
        .env("MISE_OFFLINE", "1")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
    output
}

#[test]
#[ignore = "requires the exact CI mise release; see bootstrap/managed/README.md"]
fn file_only_operations_and_conflicts() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let version = mise(&home, &["--version"], 0);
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
