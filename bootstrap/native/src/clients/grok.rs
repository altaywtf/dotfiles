use super::{
    Clients, Harness, PluginMode,
    checkouts::Checkouts,
    opencode::manifest,
    rules::{fragments, private},
};
use crate::{
    Selection,
    catalog::{self, Plugin},
    checked,
    ownership::Entry,
    transaction::store,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Error, ErrorKind},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};
mod config;
mod copies;
use copies::Destination;

const RECEIPT: &str = "grok.json";

#[derive(Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(transparent)]
struct Managed(BTreeMap<String, Link>);

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Link {
    root: PathBuf,
    rules: Option<PathBuf>,
}

impl Managed {
    fn names(&self) -> Vec<String> {
        self.0.keys().cloned().collect()
    }

    fn dirs(&self) -> Vec<String> {
        self.0
            .values()
            .filter_map(|link| link.rules.as_ref().map(|p| p.display().to_string()))
            .collect()
    }

    fn load(state: &Path) -> io::Result<Self> {
        let file = state.join(RECEIPT);
        if !checked(state, true)? || !checked(&file, false)? {
            return Ok(Self::default());
        }
        let saved: Self = serde_json::from_slice(&fs::read(file)?)?;
        for (name, link) in &saved.0 {
            if !catalog::name(name) || !link.root.is_absolute() {
                return Err(Error::other("Invalid Grok plugin receipt"));
            }
        }
        Ok(saved)
    }
}

fn read_config(path: &Path) -> io::Result<String> {
    if checked(path, false)? {
        fs::read_to_string(path)
    } else {
        Ok(String::new())
    }
}

fn target(path: &Path) -> io::Result<Option<PathBuf>> {
    match fs::read_link(path) {
        Ok(dest) => Ok(Some(dest)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::other(format!(
            "Keep existing Grok path {}: {e}",
            path.display()
        ))),
    }
}

fn reconcile(
    home: &Path,
    state: &Path,
    old: &Managed,
    next: &Managed,
    check: bool,
) -> io::Result<()> {
    let dir = home.join(".grok");
    let plugins = dir.join("plugins");
    checked(&dir, true)?;
    checked(&plugins, true)?;
    let file = dir.join("config.toml");
    let before = read_config(&file)?;
    let after = config::render(
        &before,
        &old.names(),
        &old.dirs(),
        &next.names(),
        &next.dirs(),
    )?;
    let mut changes = Vec::new();
    for name in old
        .0
        .keys()
        .chain(next.0.keys().filter(|k| !old.0.contains_key(*k)))
    {
        let path = plugins.join(name);
        let current = target(&path)?;
        let wanted = next.0.get(name).map(|link| &link.root);
        if current.is_some() && current.as_ref() != old.0.get(name).map(|link| &link.root) {
            return Err(Error::other(format!(
                "Unmanaged or edited Grok plugin link: {}",
                path.display()
            )));
        }
        if current.as_ref() != wanted {
            changes.push((path, current, wanted));
        }
    }
    if changes.is_empty() && before == after && old == next {
        return Ok(());
    }
    if check {
        return Err(Error::other(
            "Grok plugin or rule drift; run mise run agents:sync",
        ));
    }
    private(&dir)?;
    private(&plugins)?;
    private(state)?;
    for (path, current, wanted) in changes {
        if target(&path)? != current {
            return Err(Error::other("Grok link changed during sync"));
        }
        if current.is_some() {
            fs::remove_file(&path)?;
        }
        if let Some(dest) = wanted {
            symlink(dest, path)?;
        }
    }
    if before != after {
        if read_config(&file)? != before {
            return Err(Error::other("Grok configuration changed during sync"));
        }
        store(&dir, "config.toml", after.as_bytes())?;
    }
    store(state, RECEIPT, &serde_json::to_vec(next)?)
}

impl Clients {
    pub(crate) fn shared_plugins(
        &self,
        home: &Path,
        dir: &Path,
        profile: Selection,
        entries: &[Entry<Plugin>],
        mode: PluginMode,
    ) -> io::Result<()> {
        let mut checkouts = Checkouts::default();
        let open = self.opencode_with(home, dir, profile, entries, mode, &mut checkouts);
        let grok = self.grok_plugins(home, profile, entries, mode, &mut checkouts);
        match (open, grok) {
            (Err(a), Err(b)) => Err(Error::other(format!("{a}\n{b}"))),
            (a, b) => a.and(b),
        }
    }

    fn grok_plugins(
        &self,
        home: &Path,
        profile: Selection,
        entries: &[Entry<Plugin>],
        mode: PluginMode,
        checkouts: &mut Checkouts,
    ) -> io::Result<()> {
        let state = home.join(".local/state/dotfiles/agents");
        let old = Managed::load(&state)?;
        let mut next = Managed::default();
        let mut roots = BTreeMap::new();
        let mut adapted = BTreeMap::new();
        if profile.facts().workstation {
            let mut servers = serde_json::Map::new();
            for entry in entries
                .iter()
                .filter(|e| e.harnesses.contains(&Harness::Grok))
            {
                let plugin = &entry.item;
                let root = checkouts.resolve(home, plugin, mode)?;
                if !catalog::name(&plugin.name)
                    || !checked(&root, true)?
                    || !checked(&root.join("plugin.json"), false)?
                {
                    return Err(Error::other(
                        "Expected a Grok plugin with a root plugin.json",
                    ));
                }
                manifest::load(&root, &plugin.name, &mut servers)?;
                roots.insert(plugin.name.clone(), root.clone());
                let rules = !fragments(&root, &root.join("rules"))?.is_empty();
                let rules = rules.then(|| root.join("rules"));
                // The CLI only reads .mcp.json and ignores symlinked component files.
                let root = if checked(&root.join("mcp.json"), false)?
                    && !checked(&root.join(".mcp.json"), false)?
                {
                    adapted.insert(plugin.name.clone(), root);
                    Destination::Cli.base(home).join(&plugin.name)
                } else {
                    root
                };
                if next
                    .0
                    .insert(plugin.name.clone(), Link { root, rules })
                    .is_some()
                {
                    return Err(Error::other("Duplicate Grok plugin name"));
                }
            }
        }
        let check = mode == PluginMode::Check;
        let desktop = copies::sync(home, &roots, check, Destination::Editor);
        if !profile.facts().workstation || self.grok {
            copies::sync(home, &adapted, check, Destination::Cli)?;
            if !old.0.is_empty() || !next.0.is_empty() {
                reconcile(home, &state, &old, &next, check)?;
            }
        }
        desktop
    }
}
