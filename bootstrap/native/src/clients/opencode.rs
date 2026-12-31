use super::{
    Clients, Harness, checkouts,
    rules::{digest, fragments, private},
};
use crate::{Selection, catalog::Plugin, checked, ownership::Entry, transaction::store};
use serde_json::{Map, Value, json};
use std::{
    fs,
    io::{self, Error},
    path::{Path, PathBuf},
};
pub(super) mod manifest;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PluginMode {
    Check,
    Sync,
    Update,
}

fn read(path: &Path) -> io::Result<Option<String>> {
    if checked(path, false)? {
        Ok(Some(fs::read_to_string(path)?))
    } else {
        Ok(None)
    }
}

fn invalid() -> Error {
    Error::other("Invalid OpenCode settings")
}

fn add(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.contains(&path) {
        paths.push(path);
    }
}

// Paths that the last sync wrote for a plugin whose source is unavailable.
fn keep(current: Option<&Value>, key: &str, base: &Path, paths: &mut Vec<PathBuf>) {
    let saved = current.and_then(|doc| doc[key].as_array());
    for path in saved.into_iter().flatten().filter_map(Value::as_str) {
        if Path::new(path).starts_with(base) {
            add(paths, path.into());
        }
    }
}

fn update(
    dir: &Path,
    file: &str,
    before: Option<&str>,
    after: &str,
    check: bool,
) -> io::Result<()> {
    if before == Some(after) {
        return Ok(());
    }
    if check {
        return Err(Error::other(format!(
            "OpenCode configuration drift: {file}"
        )));
    }
    private(dir)?;
    if read(&dir.join(file))?.as_deref() != before {
        return Err(Error::other("OpenCode configuration changed during sync"));
    }
    store(dir, file, after.as_bytes())
}

fn model(value: &Value) -> Option<&str> {
    let name = value.as_str()?;
    let (provider, id) = name.split_once('/')?;
    let (id, variant) = id.split_once('#').unwrap_or((id, "default"));
    let valid = |part: &str| {
        !part.is_empty()
            && !part.contains(|c: char| c == '#' || c.is_whitespace() || c.is_control())
    };
    [provider, id, variant]
        .into_iter()
        .all(valid)
        .then_some(name)
}

fn personal(home: &Path, settings: &mut Value) -> io::Result<()> {
    let path = home.join(".config/dotfiles/opencode.json");
    if !path.try_exists()? && !path.is_symlink() {
        return Ok(());
    }
    let invalid = || Error::other("Invalid OpenCode settings: expected nonempty claudeConfigDirs");
    let text = read(&path.canonicalize()?)?.ok_or_else(invalid)?;
    let doc: Value = serde_json::from_str(&text).map_err(|_| invalid())?;
    let dirs = doc["claudeConfigDirs"].as_array().ok_or_else(invalid)?;
    if dirs.is_empty()
        || !dirs.iter().all(|entry| {
            entry.as_str().is_some_and(|s| {
                s == "~/.claude"
                    || s.strip_prefix("~/.claude-").is_some_and(|suffix| {
                        !suffix.is_empty()
                            && suffix
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    })
            })
        })
    {
        return Err(invalid());
    }
    settings["providers"] = json!({"claude-agent":{"settings":{"configDir":dirs}}});
    if let Some(value) = doc.get("subagentModel") {
        let model = model(value).ok_or_else(|| {
            Error::other("Invalid OpenCode settings: expected subagentModel as provider/model or provider/model#variant")
        })?;
        settings["agents"] = json!({"general":{"model":model},"explore":{"model":model}});
    }
    Ok(())
}

fn service(home: &Path, dir: &Path, devbox: bool, check: bool) -> io::Result<()> {
    let invalid = || {
        Error::other(
            "Invalid OpenCode service.json: expected an object with string environment values",
        )
    };
    let before = read(&dir.join("service.json"))?;
    let mut doc: Map<String, Value> =
        serde_json::from_str(before.as_deref().unwrap_or("{}")).map_err(|_| invalid())?;
    let env = doc
        .entry("env")
        .or_insert(json!({}))
        .as_object_mut()
        .ok_or_else(invalid)?;
    if !env.values().all(Value::is_string) {
        return Err(invalid());
    }
    let mut managed = json!({
        "OPENCODE_DISABLE_CLAUDE_CODE_SKILLS":"1",
        "OPENCODE_DISABLE_CLAUDE_CODE_PROMPT":"1"
    });
    let shim = serde_json::to_value(home.join(".local/share/mise/shims/claude"))?;
    let stale = !devbox && env.get("OPENCODE_CLAUDE_PATH") == Some(&shim);
    if devbox {
        managed["OPENCODE_CLAUDE_PATH"] = shim;
    } else if stale {
        env.remove("OPENCODE_CLAUDE_PATH");
    }
    let managed = managed.as_object().ok_or_else(invalid)?;
    if !stale && managed.iter().all(|(k, v)| env.get(k) == Some(v)) {
        return Ok(());
    }
    env.extend(managed.clone());
    update(
        dir,
        "service.json",
        before.as_deref(),
        &format!("{}\n", serde_json::to_string_pretty(&doc)?),
        check,
    )?;
    println!(
        "OpenCode service settings changed. Restart the OpenCode service when idle (docs/agents.md#opencode)."
    );
    Ok(())
}

impl Clients {
    pub fn opencode_config(
        &self,
        home: &Path,
        dir: &Path,
        profile: Selection,
        entries: &[Entry<Plugin>],
        mode: PluginMode,
    ) -> io::Result<()> {
        self.opencode_with(
            home,
            dir,
            profile,
            entries,
            mode,
            &mut checkouts::Checkouts::default(),
        )
    }

    pub(super) fn opencode_with(
        &self,
        home: &Path,
        dir: &Path,
        profile: Selection,
        entries: &[Entry<Plugin>],
        mode: PluginMode,
        checkouts: &mut checkouts::Checkouts,
    ) -> io::Result<()> {
        if !self.opencode {
            return Ok(());
        }
        if !home.is_absolute()
            || home.to_str().is_none()
            || !dir.is_absolute()
            || profile == Selection::Agent
        {
            return Err(invalid());
        }
        checked(dir, true)?;
        let before = read(&dir.join("opencode.jsonc"))?;
        let current = if let Some(text) = &before {
            let unmanaged = || Error::other("Refusing to replace unmanaged OpenCode edits");
            let (header, body) = text.split_once('\n').ok_or_else(unmanaged)?;
            if header != format!("// dotfiles agents:sync {}", digest(body.as_bytes())) {
                return Err(unmanaged());
            }
            Some(serde_json::from_str::<Value>(body).map_err(|_| invalid())?)
        } else {
            None
        };
        let facts = profile.facts();
        let check = mode == PluginMode::Check;
        let mut instructions = Vec::new();
        let mut skills = Vec::new();
        let mut servers = Map::new();
        let mut failures = Vec::new();
        let paper = home.join(".paper/bin/paper");
        if facts.personal && paper.try_exists()? {
            servers.insert(
                "paper".into(),
                json!({"type":"local","command":[paper,"mcp"]}),
            );
        }
        for entry in entries
            .iter()
            .filter(|e| e.harnesses.contains(&Harness::Opencode))
        {
            let plugin = &entry.item;
            let root = match checkouts.resolve(home, plugin, mode) {
                Ok(root) => root,
                Err(e) => {
                    failures.push(format!("OpenCode plugin {}: {e}", plugin.name));
                    let base = checkouts::base(home, plugin);
                    keep(current.as_ref(), "skills", &base, &mut skills);
                    keep(current.as_ref(), "instructions", &base, &mut instructions);
                    continue;
                }
            };
            manifest::load(&root, &plugin.name, &mut servers)?;
            let path = root.join("skills");
            if path.try_exists()? {
                add(&mut skills, path);
            }
            if !fragments(&root, &root.join("rules"))?.is_empty() {
                add(&mut instructions, root.join("rules/*.md"));
            }
        }
        // Settings don't record which plugin added a server. Keep every remote
        // one that nothing else supplies until all sources load.
        if !failures.is_empty()
            && let Some(saved) = current
                .as_ref()
                .and_then(|doc| doc["mcp"]["servers"].as_object())
        {
            for (id, server) in saved {
                if server["type"] == "remote" && !servers.contains_key(id) {
                    servers.insert(id.clone(), server.clone());
                }
            }
        }
        let browse = home.join(".local/bin/browse");
        if facts.workstation && browse.try_exists()? {
            if servers.contains_key("browse") {
                return Err(Error::other("Duplicate OpenCode browser server"));
            }
            servers.insert("browse".into(),json!({"type":"local","command":[browse,"mcp"],"cwd":home,"pool":true,"environment":{"OPENCODE_BROWSER_RUNTIME":"auto-update"}}));
        }
        let mut settings = json!({"$schema":"https://opencode.ai/config.json","compaction":{"buffer":600000},"instructions":instructions,"skills":skills,"mcp":{"servers":servers}});
        if facts.personal {
            personal(home, &mut settings)?;
        }
        let written = (|| {
            service(home, dir, facts.devbox, check)?;
            if current.as_ref() == Some(&settings) {
                return Ok(());
            }
            let body = format!("{}\n", serde_json::to_string_pretty(&settings)?);
            let text = format!(
                "// dotfiles agents:sync {}\n{body}",
                digest(body.as_bytes())
            );
            update(dir, "opencode.jsonc", before.as_deref(), &text, check)
        })();
        super::report(failures, [written])
    }
}
