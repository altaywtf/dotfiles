use super::{Value, fs};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

fn matches_skill(text: &str, actual: Option<&Value>) -> Option<bool> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let header = text
        .strip_prefix("---\r\n")
        .or_else(|| text.strip_prefix("---\n"))?;
    let (fields, body) = header.split_once("\n---")?;
    if !body.is_empty() && !body.starts_with(['\r', '\n']) {
        return None;
    }
    let fields: Value = serde_saphyr::from_str(&format!("{fields}\n")).ok()?;
    let name = fields["name"].as_str()?;
    let description = fields["description"].as_str()?;
    let invoke = match fields.get("disable-model-invocation") {
        Some(value) => !value.as_bool()?,
        None => true,
    };
    Some(actual.is_some_and(|s| {
        s["name"] == name
            && s["description"] == description
            && s["content"].as_str().map(str::trim) == Some(body.trim())
            && s["autoinvoke"].as_bool().unwrap_or(true) == invoke
    }))
}

pub(super) fn stale(dirs: &[PathBuf], response: &Value) -> Option<usize> {
    let mut live = HashMap::new();
    for entry in response["data"].as_array()? {
        entry["name"].as_str()?;
        entry["description"].as_str()?;
        entry["content"].as_str()?;
        if let Some(invoke) = entry.get("autoinvoke") {
            invoke.as_bool()?;
        }
        live.insert(Path::new(entry["path"].as_str()?), entry);
    }
    let mut stale = HashSet::new();
    for dir in dirs {
        for entry in fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            if !entry.file_type().ok()?.is_dir() {
                continue;
            }
            let file = entry.path().join("SKILL.md");
            if !file.try_exists().ok()? {
                continue;
            }
            if !matches_skill(
                &fs::read_to_string(&file).ok()?,
                live.remove(file.as_path()),
            )? {
                stale.insert(file);
            }
        }
        for path in live.keys().filter(|p| p.starts_with(dir)) {
            stale.insert(path.to_path_buf());
        }
    }
    Some(stale.len())
}
