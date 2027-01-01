use super::{
    Clients, Harness, checkouts,
    rules::{digest, fragments, private},
};
use crate::{Selection, catalog::Plugin, checked, ownership::Entry, transaction::store};
use serde_json::{Map, Value, json};
use std::{
    fs,
    io::{self, Error},
    path::Path,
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

/// Settings from the private fragment: provider accounts and the devices Broski connects to.
fn local(home: &Path) -> io::Result<Option<(Value, Option<Value>)>> {
    let path = home.join(".config/dotfiles/opencode.json");
    if !path.try_exists()? && !path.is_symlink() {
        return Ok(None);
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
    let devices = doc.get("broskiDevices");
    if devices.is_some_and(|value| {
        !value.as_object().is_some_and(|devices| {
            devices
                .iter()
                .all(|(origin, profile)| origin.starts_with("https://") && profile.is_string())
        })
    }) {
        return Err(Error::other(
            "Invalid OpenCode settings: expected broskiDevices to map HTTPS origins to fnox profiles",
        ));
    }
    Ok(Some((
        json!({"claude-agent":{"settings":{"configDir":dirs}}}),
        devices.cloned(),
    )))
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
            let root = checkouts.resolve(home, plugin, mode)?;
            manifest::load(&root, &plugin.name, &mut servers)?;
            let path = root.join("skills");
            if path.try_exists()? {
                skills.push(path);
            }
            if !fragments(&root, &root.join("rules"))?.is_empty() {
                instructions.push(root.join("rules/*.md"));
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
        if facts.personal
            && let Some((providers, devices)) = local(home)?
        {
            settings["providers"] = providers;
            // `broski setup` installs this plugin. Without it, OpenCode would report a missing one.
            if facts.workstation
                && let Some(devices) = devices
                && dir.join("plugins/broski").try_exists()?
            {
                settings["plugins"] =
                    json!([{"package":"./plugins/broski","options":{"devices":devices}}]);
            }
        }
        // Workstations get the full plugin from `broski setup` instead.
        if facts.personal && facts.devbox {
            settings["plugins"] = json!(["github:altaywtf/broski#semver:*"]);
        }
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
    }
}
