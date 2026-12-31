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
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Error, ErrorKind},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};
mod config;
mod copies;
use copies::Destination;

const RECEIPT: &str = "grok.json";
const PENDING: &str = "grok.pending.json";

#[derive(Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(transparent)]
struct Managed(BTreeMap<String, Link>);

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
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
        saved.validate()?;
        Ok(saved)
    }

    fn validate(&self) -> io::Result<()> {
        for (name, link) in &self.0 {
            if !catalog::name(name) || !link.root.is_absolute() {
                return Err(Error::other("Invalid Grok plugin receipt"));
            }
        }
        Ok(())
    }
}

// The config write follows every link change. Compare only managed entries.
#[derive(Deserialize, Serialize)]
struct Pending {
    next: Managed,
}

fn recover(home: &Path, state: &Path, old: &mut Managed, check: bool) -> io::Result<()> {
    let path = state.join(PENDING);
    if !checked(&path, false)? {
        return Ok(());
    }
    if check {
        return Err(Error::other(
            "Interrupted Grok sync; run mise run agents:sync",
        ));
    }
    let pending: Pending = serde_json::from_slice(&fs::read(&path)?)?;
    pending.next.validate()?;
    let dir = home.join(".grok");
    checked(&dir, true)?;
    let plugins = dir.join("plugins");
    checked(&plugins, true)?;
    if old != &pending.next {
        let current = read_config(&dir.join("config.toml"))?;
        let committed = !config::matches(&current, old, &pending.next)?;
        let (keep, discard) = if committed {
            if !config::matches(&current, &pending.next, old)? {
                return Err(Error::other(
                    "Edited Grok entries during interrupted sync; restore the previous or pending selection",
                ));
            }
            (&pending.next, &*old)
        } else {
            (&*old, &pending.next)
        };
        // Normal reconciliation recreates any missing links still wanted.
        for (name, link) in &discard.0 {
            let file = plugins.join(name);
            if keep.0.get(name).map(|l| &l.root) != Some(&link.root)
                && target(&file)?.as_ref() == Some(&link.root)
            {
                fs::remove_file(file)?;
            }
        }
        if committed {
            store(state, RECEIPT, &serde_json::to_vec(&pending.next)?)?;
            *old = pending.next;
        }
    }
    fs::remove_file(path)
}

fn read_config(path: &Path) -> io::Result<String> {
    if checked(path, false)? {
        fs::read_to_string(path)
    } else {
        Ok(String::new())
    }
}

fn write_config(dir: &Path, before: &str, after: &str) -> io::Result<()> {
    if read_config(&dir.join("config.toml"))? != before {
        return Err(Error::other("Grok configuration changed during sync"));
    }
    store(dir, "config.toml", after.as_bytes())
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
    workstation: bool,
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
    let after = if workstation {
        config::native_defaults(&after)?
    } else {
        after
    };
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
    let pending = Pending {
        next: Managed(next.0.clone()),
    };
    store(state, PENDING, &serde_json::to_vec(&pending)?)?;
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
        write_config(&dir, &before, &after)?;
    }
    store(state, RECEIPT, &serde_json::to_vec(next)?)?;
    fs::remove_file(state.join(PENDING))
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
        let check = mode == PluginMode::Check;
        let mut old = Managed::load(&state)?;
        recover(home, &state, &mut old, check)?;
        let mut next = Managed::default();
        let mut roots = BTreeMap::new();
        let mut adapted = BTreeMap::new();
        let mut keep = BTreeSet::new();
        let mut failures = Vec::new();
        if profile.facts().workstation {
            let mut servers = serde_json::Map::new();
            for entry in entries
                .iter()
                .filter(|e| e.harnesses.contains(&Harness::Grok))
            {
                let plugin = &entry.item;
                let root = match checkouts.resolve(home, plugin, mode) {
                    Ok(root) => root,
                    Err(e) => {
                        failures.push(format!("Grok plugin {}: {e}", plugin.name));
                        keep.insert(plugin.name.clone());
                        if let Some(link) = old.0.get(&plugin.name) {
                            next.0.insert(plugin.name.clone(), link.clone());
                        }
                        continue;
                    }
                };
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
        let desktop = copies::sync(home, &roots, &keep, check, Destination::Editor);
        let cli = (|| {
            if profile.facts().workstation && !self.grok && old.0.is_empty() {
                // Copy receipts can precede link ownership if installation was interrupted.
                copies::sync(home, &adapted, &keep, check, Destination::ExistingCli)?;
                // An existing config alone does not give us ownership of CLI plugins.
                let dir = home.join(".grok");
                let file = dir.join("config.toml");
                if checked(&dir, true)? && checked(&file, false)? {
                    let before = read_config(&file)?;
                    let after = config::native_defaults(&before)?;
                    if before != after {
                        if check {
                            return Err(Error::other(
                                "Missing Grok compatibility defaults; run mise run agents:sync",
                            ));
                        }
                        write_config(&dir, &before, &after)?;
                    }
                }
            } else {
                copies::sync(home, &adapted, &keep, check, Destination::Cli)?;
                if !old.0.is_empty() || profile.facts().workstation {
                    reconcile(
                        home,
                        &state,
                        &old,
                        &next,
                        check,
                        profile.facts().workstation,
                    )?;
                }
            }
            Ok(())
        })();
        super::report(failures, [desktop, cli])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreachable_source_keeps_its_files_and_updates_the_others() -> io::Result<()> {
        for installed in [false, true] {
            let tmp = tempfile::tempdir()?;
            let home = tmp.path().canonicalize()?;
            let clients = Clients {
                claude: None,
                codex: None,
                opencode: false,
                grok: true,
            };
            let mut entries = Vec::new();
            for name in ["lost", "good"] {
                let root = home.join(name);
                private(&root.join("rules"))?;
                store(&root.join("rules"), "guide.md", b"First")?;
                let manifest = format!(
                    r#"{{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"{name}"}}"#
                );
                store(&root, "plugin.json", manifest.as_bytes())?;
                entries.push(Entry {
                    item: Plugin {
                        name: name.into(),
                        marketplace: root.display().to_string(),
                        marketplace_id: name.into(),
                    },
                    harnesses: vec![Harness::Grok],
                });
            }
            let sync = |mode| {
                clients.grok_plugins(
                    &home,
                    Selection::Workstation,
                    &entries,
                    mode,
                    &mut Checkouts::default(),
                )
            };
            if installed {
                sync(PluginMode::Sync)?;
            }
            fs::rename(home.join("lost"), home.join("away"))?;
            store(&home.join("good/rules"), "guide.md", b"Second")?;
            let error = sync(PluginMode::Sync).unwrap_err().to_string();
            assert!(error.contains("Grok plugin lost:"), "{error}");
            let copies = home.join(".cursor/plugins/local");
            assert!(fs::read_to_string(copies.join("good/rules/guide.mdc"))?.contains("Second"));
            let links = home.join(".grok/plugins");
            assert_eq!(fs::read_link(links.join("good"))?, home.join("good"));
            assert_eq!(copies.join("lost/rules/guide.mdc").exists(), installed);
            assert_eq!(links.join("lost").is_symlink(), installed);
            let config = read_config(&home.join(".grok/config.toml"))?;
            assert!(config.contains("\"good\""));
            assert_eq!(config.contains("\"lost\""), installed);
            assert!(sync(PluginMode::Check).is_err());
            fs::rename(home.join("away"), home.join("lost"))?;
            sync(PluginMode::Sync)?;
            sync(PluginMode::Check)?;
        }
        Ok(())
    }

    #[test]
    fn recover_removal_preserves_disabled_settings_and_retires_only_owned_links() -> io::Result<()>
    {
        for leftover in [true, false] {
            let tmp = tempfile::tempdir()?;
            let home = tmp.path();
            let state = home.join("state");
            let dir = home.join(".grok");
            private(&state)?;
            private(&dir.join("plugins"))?;
            let link = dir.join("plugins/sample");
            let root = home.join("checkout");
            let mut old = Managed(BTreeMap::from([(
                "sample".into(),
                Link {
                    root: root.clone(),
                    rules: None,
                },
            )]));
            store(&state, RECEIPT, &serde_json::to_vec(&old)?)?;
            let pending = Pending {
                next: Managed::default(),
            };
            store(&state, PENDING, &serde_json::to_vec(&pending)?)?;
            if leftover {
                symlink(&root, &link)?;
            }
            let current = "[plugins]\nenabled = []\ndisabled = [\"sample\"]\n";
            store(&dir, "config.toml", current.as_bytes())?;
            recover(home, &state, &mut old, false)?;
            assert!(!link.is_symlink());
            assert!(Managed::load(&state)?.0.is_empty());
            assert_eq!(read_config(&dir.join("config.toml"))?, current);
        }
        Ok(())
    }

    #[test]
    fn recover_interrupted_grok_sync_before_and_after_config_write() -> io::Result<()> {
        for committed in [false, true] {
            let tmp = tempfile::tempdir()?;
            let home = tmp.path();
            let state = home.join("state");
            let dir = home.join(".grok");
            private(&state)?;
            private(&dir.join("plugins"))?;
            let link = dir.join("plugins/sample");
            let root = home.join("checkout");
            let next = Managed(BTreeMap::from([(
                "sample".into(),
                Link {
                    root: root.clone(),
                    rules: None,
                },
            )]));
            let after = config::render("", &[], &[], &next.names(), &[])?;
            let pending = Pending { next };
            store(&state, PENDING, &serde_json::to_vec(&pending)?)?;
            symlink(&root, &link)?;
            let unrelated = "theme = \"dark\"\n";
            let current = format!("{unrelated}{}", if committed { &after } else { "" });
            store(&dir, "config.toml", current.as_bytes())?;
            let mut old = Managed::load(&state)?;
            assert!(recover(home, &state, &mut old, true).is_err());
            assert_eq!(fs::read_link(&link)?, root);
            recover(home, &state, &mut old, false)?;
            reconcile(home, &state, &old, &pending.next, false, false)?;
            assert_eq!(fs::read_link(&link)?, root);
            let result = read_config(&dir.join("config.toml"))?;
            assert!(result.starts_with(unrelated) && result.ends_with(&after));
            assert!(!state.join(PENDING).exists());
            assert!(Managed::load(&state)? == pending.next);
        }
        Ok(())
    }
}
