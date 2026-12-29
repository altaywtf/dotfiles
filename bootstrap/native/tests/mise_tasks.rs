#![cfg(unix)]

use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn mise(args: &[&str], success: bool) -> Vec<u8> {
    let home = tempfile::tempdir().unwrap();
    mise_in(home.path(), args, success)
}

fn mise_in(home: &Path, args: &[&str], success: bool) -> Vec<u8> {
    let repo = fs::canonicalize("../..").unwrap();
    let result = Command::new("mise")
        .current_dir(&repo)
        .env_clear()
        .env("HOME", home)
        .env("PATH", env::var_os("PATH").unwrap())
        .env("MISE_TRUSTED_CONFIG_PATHS", &repo)
        .env("MISE_TASK_RUN_AUTO_INSTALL", "false")
        .env("MISE_OFFLINE", "1")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(result.status.success(), success, "{args:?}: {result:?}");
    if success {
        result.stdout
    } else {
        result.stderr
    }
}

#[test]
fn one_validated_task_graph() {
    #[derive(Deserialize)]
    struct Task {
        name: String,
        depends: Vec<String>,
        source: PathBuf,
    }
    mise(&["tasks", "validate", "--errors-only"], true);
    let listing = mise(&["tasks", "--hidden", "--json"], true);
    let tasks: Vec<Task> = serde_json::from_slice(&listing).unwrap();
    let config = fs::canonicalize("../../mise.toml").unwrap();
    for name in ["audit", "verify:bootstrap"] {
        assert!(tasks.iter().any(|task| task.name == name), "missing {name}");
    }
    for task in tasks {
        assert_eq!(task.source, config, "{}: {:?}", task.name, task.depends);
    }
}

#[test]
fn checkout_does_not_request_node_or_pnpm() {
    let listing = mise(&["ls", "--current", "--json"], true);
    let tools: BTreeMap<String, Vec<serde_json::Value>> = serde_json::from_slice(&listing).unwrap();
    for name in ["node", "pnpm"] {
        assert!(!tools.contains_key(name), "checkout requests {name}");
    }
}

#[cfg(feature = "test-chezmoi")]
#[test]
fn profile_owns_node_and_pnpm_inside_the_checkout() {
    #[derive(Deserialize)]
    struct Tool {
        #[serde(default)]
        requested_version: String,
        source: Source,
    }
    #[derive(Deserialize)]
    struct Source {
        path: PathBuf,
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let source = fs::canonicalize("../../chezmoi").unwrap();
    let pins: toml::Value =
        toml::from_str(&fs::read_to_string(source.join(".chezmoitemplates/mise.toml")).unwrap())
            .unwrap();
    let mut tx =
        dotfiles::Transaction::begin(&home, &["plan", "apply", "base"].map(String::from)).unwrap();
    tx.select_initial().unwrap();
    tx.apply_managed(&source, false).unwrap();
    let listing = mise_in(&home, &["ls", "--current", "--json"], true);
    let tools: BTreeMap<String, Vec<Tool>> = serde_json::from_slice(&listing).unwrap();
    for name in ["node", "pnpm"] {
        let [tool] = tools[name].as_slice() else {
            panic!("expected one {name} pin")
        };
        assert_eq!(
            tool.source.path,
            home.join(".config/mise/config.toml"),
            "{name}"
        );
        assert_eq!(
            tool.requested_version,
            pins["tools"][name].as_str().unwrap(),
            "{name}"
        );
    }
}

#[test]
fn unknown_task_arguments_fail() {
    let audit = mise(&["run", "audit", "unknown"], false);
    let error = String::from_utf8(audit).unwrap();
    assert!(
        error
            .split_once("Invalid choice")
            .is_some_and(|(_, rest)| rest.contains("unknown")),
        "{error}"
    );
    mise(&["run", "verify:bootstrap", "unknown"], false);

    // A missing checkout runtime can also fail the bridge. Check the native parser directly.
    let home = tempfile::tempdir().unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_dotfiles"))
        .env_clear()
        .env("HOME", home.path())
        .args(["check", "unknown"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2), "{result:?}");
}
