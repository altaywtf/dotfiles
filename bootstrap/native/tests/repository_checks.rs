//! Repository runtime pins, release gates and Renovate extraction.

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
        "workstation/mise.toml",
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
    let rule = renovate()
        .package_rules
        .into_iter()
        .find(|rule| rule["groupName"] == "mise CLI patch and minor")
        .expect("Renovate mise CLI rule");
    (
        toml::from_str(settings).unwrap(),
        serde_json::from_value(rule).unwrap(),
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

#[test]
fn xcode_pin_names_a_release_and_build() {
    let pin: Value = serde_json::from_str(&read("chezmoi/.chezmoidata/xcode.json")).unwrap();
    assert_eq!(pin["version"], 1);
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (major, minor) = pin["release"].as_str().unwrap().split_once('.').unwrap();
    assert!(digits(major) && digits(minor));
    let build = pin["build"].as_str().unwrap();
    let (major, rest) = build.split_at(build.find(|c: char| c.is_ascii_uppercase()).unwrap());
    let suffix = &rest[1..];
    assert!(
        digits(major)
            && digits(
                suffix
                    .strip_suffix(|c: char| c.is_ascii_lowercase())
                    .unwrap_or(suffix)
            )
    );
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Renovate {
    package_rules: Vec<Value>,
    #[cfg(feature = "test-chezmoi")]
    custom_managers: Vec<Manager>,
}

#[cfg(feature = "test-chezmoi")]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manager {
    custom_type: String,
    manager_file_patterns: Vec<String>,
    match_strings: Vec<String>,
    dep_name_template: Option<String>,
    datasource_template: Option<String>,
    extract_version_template: Option<String>,
    versioning_template: Option<String>,
}

fn renovate() -> Renovate {
    let config: Value = serde_json::from_str(&read("renovate.json")).unwrap();
    for rule in config["packageRules"].as_array().unwrap() {
        let fields = rule.as_object().unwrap();
        for (key, value) in fields {
            match key.as_str() {
                "groupName" => assert!(value.is_string(), "{key}"),
                "automerge" => assert!(value.is_boolean(), "{key}"),
                "matchManagers" | "matchFileNames" | "matchDepNames" | "matchPackageNames"
                | "matchUpdateTypes" => assert!(
                    value
                        .as_array()
                        .is_some_and(|names| names.iter().all(Value::is_string)),
                    "{key}"
                ),
                _ => (),
            }
        }
    }
    for manager in config["customManagers"].as_array().unwrap() {
        for key in [
            "currentValueTemplate",
            "depNameTemplate",
            "datasourceTemplate",
            "extractVersionTemplate",
            "versioningTemplate",
        ] {
            assert!(manager.get(key).is_none_or(Value::is_string), "{key}");
        }
    }
    serde_json::from_value(config).unwrap()
}

#[test]
fn a_cli_release_is_adopted_without_waiting_or_planning_another() {
    let pin = read("bootstrap/native/release");
    assert!(pin.starts_with('v') && pin.ends_with('\n') && pin.lines().count() == 1);
    let rules = renovate().package_rules;
    let (at, rule) = rules
        .iter()
        .enumerate()
        .find(|(_, rule)| rule["matchPackageNames"] == serde_json::json!(["altaywtf/dotfiles"]))
        .unwrap();
    assert_eq!(rule.get("minimumReleaseAge"), Some(&Value::Null));
    assert_eq!(rule["schedule"], serde_json::json!(["at any time"]));
    assert_eq!(rule["automerge"], true);
    // Majors too. A later rule without a package filter could undo this one.
    assert!(rule.get("matchUpdateTypes").is_none());
    for later in &rules[at + 1..] {
        assert!(
            ["matchDepNames", "matchPackageNames", "matchFileNames"]
                .iter()
                .any(|key| later.get(key).is_some())
        );
    }
    let wax: Value = serde_json::from_str(&read("wax.json")).unwrap();
    let kind = &rule["semanticCommitType"];
    assert_eq!(kind, "ci");
    assert!(!wax["tracks"][0]["patch"].as_array().unwrap().contains(kind));
}

#[test]
fn documented_clones_start_from_verified() {
    let guide = read("docs/bootstrap.md");
    let mut clones = 0;
    let mut lines = guide.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if !line.starts_with("git clone https://github.com/altaywtf/dotfiles.git") {
            continue;
        }
        clones += 1;
        assert_eq!(lines.next(), Some("cd ~/projects/dotfiles"));
        assert_eq!(lines.next(), Some("git reset --keep origin/verified"));
        assert_eq!(lines.next(), Some("./dotfiles prepare"));
    }
    assert_eq!(clones, 2);
}

#[test]
fn pnpm_release_schedule_and_age_are_shared_across_managers() {
    let rules = renovate().package_rules;
    let settle = |manager: &str| {
        let mut merged = BTreeMap::new();
        for rule in &rules {
            if rule
                .get("matchManagers")
                .is_some_and(|managers| !managers.as_array().unwrap().iter().any(|m| m == manager))
            {
                continue;
            }
            if ["matchDepNames", "matchPackageNames"].iter().any(|key| {
                rule.get(key).is_some_and(|names| {
                    let names = names.as_array().unwrap();
                    names.iter().any(|n| n == "!pnpm")
                        || (!names.iter().any(|n| n == "pnpm")
                            && !names.iter().all(|n| n.as_str().unwrap().starts_with('!')))
                })
            }) {
                continue;
            }
            for key in ["minimumReleaseAge", "schedule", "groupName"] {
                if let Some(value) = rule.get(key) {
                    merged.insert(key, value.clone());
                }
            }
        }
        merged
    };
    let mise = settle("mise");
    assert_eq!(mise, settle("npm"));
    assert_eq!(mise["groupName"], "pnpm");
}

// Renovate accepts RE2 patterns. Use the Go regexp engine in the pinned
// chezmoi test dependency. Patterns and repository bytes are data, never code.
#[cfg(feature = "test-chezmoi")]
fn matches(pattern: &str, inputs: &[&str]) -> Vec<[String; 4]> {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("input.json");
    fs::write(
        &input,
        serde_json::to_vec(&serde_json::json!({"pattern":pattern,"inputs":inputs})).unwrap(),
    )
    .unwrap();
    let template = r#"{{ $input := include .inputFile | fromJson }}
{{ $matches := list }}
{{ range $text := $input.inputs }}
{{ range regexFindAll $input.pattern $text -1 }}
{{ $matches = append $matches (list $text (regexReplaceAll $input.pattern . "${currentValue}") (regexReplaceAll $input.pattern . "${currentDigest}") (regexReplaceAll $input.pattern . "${depName}")) }}
{{ end }}
{{ end }}
{{ $matches | toJson }}"#;
    let out = std::process::Command::new("chezmoi")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", tmp.path())
        .arg("--override-data")
        .arg(serde_json::json!({"inputFile":input}).to_string())
        .args(["execute-template", template])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}: {}",
        pattern,
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[cfg(feature = "test-chezmoi")]
#[test]
fn renovate_extracts_every_custom_pattern_and_annotated_pin() {
    let output = std::process::Command::new("git")
        .args(["-C", "../..", "ls-files", "-z"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let paths = String::from_utf8(output.stdout).unwrap();
    let files: Vec<_> = paths.split_terminator('\0').collect();
    let mut extracted = BTreeSet::new();
    for manager in renovate().custom_managers {
        assert_eq!(manager.custom_type, "regex");
        let mut owned = BTreeSet::new();
        for pattern in &manager.manager_file_patterns {
            let regex = pattern
                .strip_prefix('/')
                .unwrap()
                .strip_suffix('/')
                .unwrap();
            for [path, ..] in matches(regex, &files) {
                owned.insert(path);
            }
        }
        for pattern in &manager.match_strings {
            let mut found = false;
            for path in &owned {
                if !matches(pattern, &[&read(path)]).is_empty() {
                    extracted.insert(path.clone());
                    found = true;
                }
            }
            assert!(found, "unmatched Renovate pattern: {pattern}");
        }
    }
    for path in files
        .into_iter()
        .filter(|path| path.ends_with(".ts") || path.ends_with(".toml"))
    {
        if read(path)
            .lines()
            .any(|line| line.starts_with("// renovate: ") || line.starts_with("# renovate: "))
        {
            assert!(
                extracted.contains(path),
                "missing Renovate coverage: {path}"
            );
        }
    }
}

// The attachments datasource requests `releases/tags/{currentValue}` verbatim,
// so a stripped `v` fails the whole lookup.
#[cfg(feature = "test-chezmoi")]
#[test]
fn release_attachment_pins_are_literal_release_tags() {
    let mut checked = BTreeSet::new();
    for manager in renovate().custom_managers {
        if manager.datasource_template.as_deref() != Some("github-release-attachments") {
            continue;
        }
        let name = manager
            .dep_name_template
            .as_deref()
            .unwrap_or("GitHub archive");
        assert_eq!(manager.extract_version_template, None, "{name}");
        let [file] = &manager.manager_file_patterns[..] else {
            panic!("{name}: expected one file");
        };
        let path = file
            .strip_prefix("/^")
            .unwrap()
            .strip_suffix("$/")
            .unwrap()
            .replace('\\', "");
        let source = read(&path);
        for pattern in &manager.match_strings {
            let pins = matches(pattern, &[&source]);
            assert!(!pins.is_empty(), "{name}");
            for [_, tag, digest, captured] in pins {
                let name = manager.dep_name_template.as_ref().unwrap_or(&captured);
                assert!(tag.starts_with('v'), "{name}: {tag}");
                assert_eq!(digest.len(), 64, "{name}");
                checked.insert(name.clone());
            }
        }
    }
    assert!(checked.iter().any(|name| name.ends_with("/slopwake")));
    assert!(checked.contains("anomalyco/switchblade"));
}

#[cfg(feature = "test-chezmoi")]
#[test]
fn bootstrap_pins_match_ci_and_renovate_for_both_architectures() {
    let verify: Value = serde_saphyr::from_str(&read(".github/workflows/verify.yml")).unwrap();
    let version = verify["env"]["MISE_VERSION"].as_str().unwrap();
    assert!(version.starts_with('v'));
    let guide = read("docs/bootstrap.md");
    let versions: Vec<_> = guide
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix("mise_version="))
        .collect();
    assert_eq!(versions, [version, version]);
    let config = renovate();
    let manager = config
        .custom_managers
        .iter()
        .find(|m| {
            m.custom_type == "regex"
                && m.dep_name_template.as_deref() == Some("jdx/mise")
                && m.manager_file_patterns
                    .iter()
                    .any(|p| p == r"/^docs/bootstrap\.md$/")
        })
        .unwrap();
    assert_eq!(
        manager.datasource_template.as_deref(),
        Some("github-release-attachments")
    );
    assert_eq!(manager.versioning_template.as_deref(), Some("semver"));
    let extracted: Vec<_> = manager
        .match_strings
        .iter()
        .flat_map(|pattern| matches(pattern, &[&guide]))
        .collect();
    assert_eq!(extracted.len(), 2);
    for [_, value, digest, _] in &extracted {
        assert_eq!(value, version);
        assert_eq!(digest.len(), 64);
        assert!(
            digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
    }
    assert_ne!(extracted[0][2], extracted[1][2]);
    assert!(config.package_rules.iter().any(|rule| {
        rule["groupName"] == "mise"
            && rule["matchPackageNames"]
                .as_array()
                .is_some_and(|packages| packages.iter().any(|p| p == "jdx/mise"))
    }));
}

#[test]
fn platform_mise_templates_share_the_claude_code_pin() {
    let version = |file: &str| {
        let template: Template =
            toml::from_str(&read(&format!("chezmoi/.chezmoitemplates/{file}"))).unwrap();
        match &template.tools["github:anthropics/claude-code"] {
            Tool::Simple(version) | Tool::Detailed { version } => version.as_str().to_owned(),
        }
    };
    assert_eq!(version("darwin/mise.toml"), version("linux/mise.toml"));
}

#[test]
fn mise_baselines_share_the_minimum_version() {
    let minimum = |file: &str| {
        let config: toml::Table = toml::from_str(&read(file)).unwrap();
        config["min_version"].as_str().unwrap().to_owned()
    };
    assert_eq!(minimum("mise.desktop.toml"), minimum("mise.spotlight.toml"));
}

#[cfg(feature = "test-chezmoi")]
#[test]
fn workflows_use_the_ci_mise_version() {
    let verify: Value = serde_saphyr::from_str(&read(".github/workflows/verify.yml")).unwrap();
    let version = verify["env"]["MISE_VERSION"].as_str().unwrap();
    for name in ["verify", "migration-lab", "windows", "release"] {
        let workflow: Value =
            serde_saphyr::from_str(&read(&format!(".github/workflows/{name}.yml"))).unwrap();
        assert_eq!(
            workflow["env"]["MISE_VERSION"].as_str(),
            Some(version),
            "{name}"
        );
        for job in workflow["jobs"].as_object().unwrap().values() {
            let Some(steps) = job["steps"].as_array() else {
                continue;
            };
            for step in steps {
                if step["uses"]
                    .as_str()
                    .is_some_and(|uses| uses.starts_with("jdx/mise-action@"))
                {
                    assert_eq!(step["with"]["version"], "${{ env.MISE_VERSION }}", "{name}");
                }
            }
        }
    }
}
