#![cfg(unix)]

use serde::Deserialize;
use std::{collections::BTreeMap, env, fs, path::PathBuf, process::Command};

fn mise(args: &[&str], success: bool) -> Vec<u8> {
    let home = tempfile::tempdir().unwrap();
    let repo = fs::canonicalize("../..").unwrap();
    let result = Command::new("mise")
        .current_dir(&repo)
        .env_clear()
        .env("HOME", home.path())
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
fn checkout_pins_resolve_without_global_config() {
    #[derive(Deserialize)]
    struct Tool {
        #[serde(default)]
        requested_version: String,
    }
    let listing = mise(&["ls", "--current", "--json"], true);
    let tools: BTreeMap<String, Vec<Tool>> = serde_json::from_slice(&listing).unwrap();
    let node = fs::read_to_string("../../.node-version").unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read("../../package.json").unwrap()).unwrap();
    assert_eq!(tools["node"][0].requested_version, node.trim());
    let pnpm = &tools["pnpm"][0].requested_version;
    assert_eq!(manifest["packageManager"], format!("pnpm@{pnpm}"));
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
