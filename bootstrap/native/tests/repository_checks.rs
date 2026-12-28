//! Repository pin checks shared with verify/runtime-pins.test.ts during migration.

use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

fn read(file: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::read_to_string(root.join(file)).unwrap_or_else(|error| panic!("{file}: {error}"))
}

#[derive(Deserialize)]
struct Template {
    tools: BTreeMap<String, Tool>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Tool {
    Simple(String),
    Detailed { version: String },
}

fn check_pins(source: &str) -> Result<(), String> {
    let template: Template = toml::from_str(source).map_err(|e| e.to_string())?;
    for (name, tool) in template.tools {
        let (Tool::Simple(version) | Tool::Detailed { version }) = tool;
        if version.is_empty()
            || version == "latest"
            || version.starts_with(['~', '^', '<', '>', '=', '*'])
            || version.ends_with(['*', 'x', 'X'])
            || version.contains(char::is_whitespace)
        {
            return Err(format!("{name}: expected an exact pin, got {version:?}"));
        }
    }
    Ok(())
}

#[test]
fn mise_templates_are_standalone_toml_with_exact_pins() {
    toml::from_str::<toml::Table>(&read("chezmoi/.chezmoitemplates/mise-tasks.toml"))
        .expect("mise-tasks.toml");
    for file in [
        "mise.toml",
        "darwin/mise.toml",
        "linux/mise.toml",
        "devbox/mise.toml",
        "personal/mise.toml",
    ] {
        let source = read(&format!("chezmoi/.chezmoitemplates/{file}"));
        check_pins(&source).unwrap_or_else(|error| panic!("{file}: {error}"));
    }
}

#[test]
fn both_pin_forms_reject_ranges_and_missing_versions() {
    for version in [
        "", "latest", "~1", "^1", "<1", ">1", "=1", "*1", "1.*", "1.x", "1.X", "1 2",
    ] {
        for entry in [
            format!("\"{version}\""),
            format!("{{ version = \"{version}\" }}"),
        ] {
            let source = format!("[tools]\nexample = {entry}");
            let error = check_pins(&source).unwrap_err();
            assert!(
                error.starts_with("example: expected an exact pin"),
                "{error}"
            );
        }
    }
    for source in ["[tools", "[other]", "[tools]\na = {}", "[tools]\na = 1"] {
        assert!(check_pins(source).is_err(), "{source}");
    }
    check_pins("[tools]\na = 'temurin-25'\nb = { version = '1.2.3', os = ['linux'] }").unwrap();
}

#[derive(Deserialize, Clone)]
struct Settings {
    minimum_release_age: String,
    minimum_release_age_excludes: BTreeSet<String>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct CliRule {
    match_dep_names: BTreeSet<String>,
    match_update_types: Vec<String>,
    minimum_release_age: Value,
    automerge: Option<bool>,
}

fn release_policy() -> (Settings, CliRule) {
    let source = read("chezmoi/private_dot_config/mise/config.toml.tmpl");
    let (_, settings) = source.split_once("[settings]").expect("mise settings");
    let (settings, _) = settings
        .split_once("[settings.github]")
        .expect("GitHub settings");
    let renovate: Value = serde_json::from_str(&read("renovate.json")).unwrap();
    let rule = renovate["packageRules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|rule| rule["groupName"] == "mise CLI patch and minor")
        .expect("Renovate mise CLI rule");
    (
        toml::from_str(settings).unwrap(),
        serde_json::from_value(rule.clone()).unwrap(),
    )
}

fn check_policy(settings: &Settings, rule: &CliRule) -> Result<(), &'static str> {
    if settings.minimum_release_age != "1d" {
        return Err("mise default release age");
    }
    if !rule.match_dep_names.contains("github:anomalyco/blood") {
        return Err("Blood missing from CLI group");
    }
    if rule.automerge == Some(false) || !rule.minimum_release_age.is_null() {
        return Err("Renovate CLI update hold");
    }
    if rule.match_update_types != ["patch", "minor", "pin"] {
        return Err("Renovate CLI update types");
    }
    let mut expected = rule.match_dep_names.clone();
    expected.extend(["node".to_owned(), "python".to_owned()]);
    if settings.minimum_release_age_excludes != expected {
        return Err("mise and Renovate exclusions differ");
    }
    for tool in [
        "bun",
        "java",
        "ruby",
        "go",
        "uv",
        "pnpm",
        "npm:@playwright/cli",
    ] {
        if expected.contains(tool) {
            return Err("required release age bypassed");
        }
    }
    Ok(())
}

#[test]
fn mise_allows_immediate_cli_node_and_python_updates() {
    let (settings, rule) = release_policy();
    check_policy(&settings, &rule).unwrap();
}

#[test]
fn release_policy_rejects_drift_and_coordinated_bypasses() {
    let (settings, rule) = release_policy();
    let mut changed = settings.clone();
    changed.minimum_release_age = "0d".into();
    assert_eq!(
        check_policy(&changed, &rule),
        Err("mise default release age")
    );
    for name in ["node", "python", "github:anomalyco/blood"] {
        let mut changed = settings.clone();
        changed.minimum_release_age_excludes.remove(name);
        assert_eq!(
            check_policy(&changed, &rule),
            Err("mise and Renovate exclusions differ")
        );
    }
    let mut changed = rule.clone();
    changed.match_dep_names.remove("github:anomalyco/blood");
    assert_eq!(
        check_policy(&settings, &changed),
        Err("Blood missing from CLI group")
    );
    let mut changed = rule.clone();
    changed.automerge = Some(false);
    assert_eq!(
        check_policy(&settings, &changed),
        Err("Renovate CLI update hold")
    );
    let mut changed = rule.clone();
    changed.minimum_release_age = Value::from("1d");
    assert_eq!(
        check_policy(&settings, &changed),
        Err("Renovate CLI update hold")
    );
    let mut changed = rule.clone();
    changed.match_update_types.push("major".into());
    assert_eq!(
        check_policy(&settings, &changed),
        Err("Renovate CLI update types")
    );
    for tool in [
        "bun",
        "java",
        "ruby",
        "go",
        "uv",
        "pnpm",
        "npm:@playwright/cli",
    ] {
        let mut settings = settings.clone();
        let mut rule = rule.clone();
        settings.minimum_release_age_excludes.insert(tool.into());
        rule.match_dep_names.insert(tool.into());
        assert_eq!(
            check_policy(&settings, &rule),
            Err("required release age bypassed")
        );
    }
}
