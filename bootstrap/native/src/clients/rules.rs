use super::*;
use crate::{
    catalog::Plugin,
    checked,
    ownership::{Entry, Identity},
    transaction::store,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, symlink},
    path::{Component, Path},
};

pub(super) fn private(dir: &Path) -> io::Result<()> {
    if !checked(dir, true)? {
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(dir)?;
        checked(dir, true)?;
    }
    Ok(())
}

pub(super) fn fragments(root: &Path, dir: &Path) -> io::Result<Vec<String>> {
    if !dir.try_exists()? {
        return Ok(vec![]);
    }
    if !dir.canonicalize()?.starts_with(root.canonicalize()?) {
        return Err(Error::other("Rule directory escapes plugin cache"));
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file() && entry.path().extension().is_some_and(|s| s == "md") {
            names.push(entry.file_name());
        }
    }
    names.sort();
    let mut bodies = vec![];
    for name in names {
        let text = fs::read_to_string(dir.join(name))?
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        if !text.trim().is_empty() {
            bodies.push(text.trim().to_string());
        }
    }
    Ok(bodies)
}

pub(super) fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn write_rules(home: &Path, dir: &Path, parts: Vec<String>) -> io::Result<()> {
    let path = dir.join("AGENTS.md");
    let receipts = home.join(".local/state/dotfiles/agents/rules");
    let key = digest(path.as_os_str().as_encoded_bytes());
    let receipt = receipts.join(&key);
    let next = format!("{}\n", parts.join("\n\n"));
    let current = match checked(&path, false) {
        Ok(true) => Some(fs::read(&path)?),
        Ok(false) => None,
        Err(e) => {
            eprintln!("Kept unverified rule: {e}");
            return Ok(());
        }
    };
    let previous = if checked(&receipts, true)? && checked(&receipt, false)? {
        String::from_utf8(fs::read(&receipt)?).ok()
    } else {
        None
    };
    if let Some(bytes) = &current {
        if (parts.is_empty() || bytes != next.as_bytes()) && previous != Some(digest(bytes)) {
            eprintln!("Kept modified or unverified rule: {}", path.display());
            return Ok(());
        }
        if parts.is_empty() {
            private(dir)?;
            fs::remove_file(path)?;
            return fs::remove_file(receipt);
        }
    }
    if parts.is_empty() {
        return Ok(());
    }
    private(dir)?;
    private(&receipts)?;
    if current.as_deref() != Some(next.as_bytes()) || fs::metadata(&path)?.mode() & 0o777 != 0o600 {
        store(dir, "AGENTS.md", next.as_bytes())?;
    }
    let hash = digest(next.as_bytes());
    if previous.as_ref() != Some(&hash) {
        store(&receipts, &key, hash.as_bytes())?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct Installed {
    installed: Vec<Package>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Package {
    name: String,
    marketplace_name: String,
    version: String,
    installed: bool,
}

impl Clients {
    pub fn codex_rules(
        &self,
        home: &Path,
        dir: &Path,
        entries: &[Entry<Plugin>],
    ) -> io::Result<()> {
        if self.codex.is_none() {
            return Ok(());
        }
        if let Some(parts) = self.codex_parts(home, dir, entries)? {
            write_rules(home, dir, parts)?;
        }
        Ok(())
    }

    fn codex_parts(
        &self,
        home: &Path,
        dir: &Path,
        entries: &[Entry<Plugin>],
    ) -> io::Result<Option<Vec<String>>> {
        if !dir.is_absolute() {
            return Err(Error::other("Expected absolute Codex home"));
        }
        let cache = dir.join("plugins/cache");
        let mut seen = BTreeSet::new();
        let mut installed = Vec::new();
        let mut parts = vec![];
        for plugin in entries
            .iter()
            .filter(|e| e.harnesses.contains(&Harness::Codex))
            .map(|e| &e.item)
        {
            let market = &plugin.marketplace_id;
            if seen.insert(market) {
                let binary = self
                    .codex
                    .as_ref()
                    .ok_or_else(|| Error::other("Missing Codex client"))?;
                let reply = capture(
                    Command::new(binary).current_dir(home).args([
                        "plugin",
                        "list",
                        "--marketplace",
                        market,
                        "--json",
                    ]),
                    "Codex",
                )?;
                if reply.code != Some(0) {
                    return Err(
                        reply.failure(&format!("Codex plugin list --marketplace {market} --json"))
                    );
                }
                let list: Installed = serde_json::from_str(&reply.stdout)
                    .map_err(|_| Error::other("Invalid Codex plugin list"))?;
                installed.extend(
                    list.installed
                        .into_iter()
                        .filter(|p| p.installed && p.marketplace_name == *market),
                );
            }
            let Some(pkg) = installed
                .iter()
                .find(|p| p.name == plugin.name && p.marketplace_name == *market)
            else {
                eprintln!(
                    "Kept Codex rules; missing {}. Restore its declaration in the owning checkout before syncing.",
                    plugin.key()
                );
                return Ok(None);
            };
            if [market, &plugin.name, &pkg.version]
                .iter()
                .any(|s| matches!(s.as_str(), "" | "." | "..") || s.contains(['/', '\\']))
            {
                return Err(Error::other("Invalid plugin cache path"));
            }
            parts.extend(fragments(
                &cache,
                &cache
                    .join(market)
                    .join(&plugin.name)
                    .join(&pkg.version)
                    .join("rules"),
            )?);
        }
        Ok(Some(parts))
    }
}

#[derive(Deserialize)]
struct Location {
    #[serde(rename = "installLocation")]
    root: PathBuf,
}
#[derive(Deserialize)]
struct Market {
    plugins: Vec<Source>,
}
#[derive(Deserialize)]
struct Source {
    name: String,
    source: serde_json::Value,
}

pub(super) struct Markets(BTreeMap<String, Location>);
impl Markets {
    pub(super) fn read(home: &Path) -> io::Result<Self> {
        let path = home.join(".claude/plugins/known_marketplaces.json");
        if !path.try_exists()? {
            return Ok(Self(BTreeMap::new()));
        }
        let locations: BTreeMap<String, Location> = serde_json::from_slice(&fs::read(path)?)?;
        if locations.values().any(|l| {
            !l.root.is_absolute()
                || l.root.parent().is_none()
                || l.root.components().any(|c| c == Component::ParentDir)
        }) {
            return Err(Error::other("Invalid marketplace root"));
        }
        Ok(Self(locations))
    }

    pub(super) fn root(&self, p: &Plugin) -> io::Result<Option<PathBuf>> {
        let Some(location) = self.0.get(&p.marketplace_id) else {
            return Ok(None);
        };
        Self::local_plugin(&location.root, p)
    }

    pub(super) fn local_plugin(base: &Path, p: &Plugin) -> io::Result<Option<PathBuf>> {
        let path = base.join(".claude-plugin/marketplace.json");
        if !path.try_exists()? {
            return Ok(None);
        }
        if !path.canonicalize()?.starts_with(base.canonicalize()?) {
            return Err(Error::other("Linked manifest escapes marketplace"));
        }
        let market: Market = serde_json::from_slice(&fs::read(path)?)?;
        let source = market
            .plugins
            .iter()
            .find(|s| s.name == p.name)
            .and_then(|s| s.source.as_str())
            .ok_or_else(|| Error::other("Missing local plugin source"))?;
        let root = base.join(source);
        if !root.starts_with(base) || root.components().any(|c| c == Component::ParentDir) {
            return Err(Error::other("Plugin source escapes marketplace"));
        }
        if !root.try_exists()? {
            return Ok(None);
        }
        if !root.canonicalize()?.starts_with(base.canonicalize()?) {
            return Err(Error::other("Linked plugin escapes marketplace"));
        }
        Ok(Some(root.components().collect()))
    }
}

impl Clients {
    pub fn check_rules(
        &self,
        home: &Path,
        codex: &Path,
        entries: &[Entry<Plugin>],
    ) -> io::Result<()> {
        if self.claude.is_some() {
            let mut markets = Markets::read(home)?;
            for entry in entries
                .iter()
                .filter(|e| e.harnesses.contains(&Harness::Claude))
            {
                let id = &entry.item.marketplace_id;
                let location = markets.0.entry(id.clone()).or_insert_with(|| Location {
                    root: home.join(".claude/plugins/marketplaces").join(id),
                });
                let manifest = location.root.join(".claude-plugin/marketplace.json");
                let Some(root) = markets.root(&entry.item)? else {
                    return Err(Error::other(format!(
                        "missing {} or plugin {}; run mise run agents:sync",
                        manifest.display(),
                        entry.item.key()
                    )));
                };
                let rules = root.join("rules");
                if fragments(&root, &rules)?.is_empty() {
                    continue;
                }
                let link = home.join(".claude/rules").join(entry.item.key());
                match fs::read_link(&link) {
                    Ok(target) if target == rules => (),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        return Err(Error::other(format!(
                            "missing {}; run mise run agents:sync",
                            link.display()
                        )));
                    }
                    _ => {
                        return Err(Error::other(format!(
                            "Blocked Claude rule link {}; review it before sync",
                            link.display()
                        )));
                    }
                }
            }
        }
        if self.codex.is_some() {
            let parts = self
                .codex_parts(home, codex, entries)?
                .ok_or_else(|| Error::other("Missing Codex plugin; run mise run agents:sync in the checkout that declares it, or remove it from that checkout’s explicit plugins list"))?;
            let path = codex.join("AGENTS.md");
            let receipts = home.join(".local/state/dotfiles/agents/rules");
            let receipt = receipts.join(digest(path.as_os_str().as_encoded_bytes()));
            if !checked(&path, false)? {
                if parts.is_empty() {
                    return Ok(());
                }
                return Err(Error::other(format!(
                    "missing {}; run mise run agents:sync",
                    path.display()
                )));
            }
            let bytes = fs::read(&path)?;
            let owned = checked(&receipts, true)?
                && checked(&receipt, false)?
                && fs::read(receipt)? == digest(&bytes).as_bytes();
            if owned {
                if parts.is_empty() || bytes != format!("{}\n", parts.join("\n\n")).as_bytes() {
                    return Err(Error::other(format!(
                        "Outdated {}; run mise run agents:sync",
                        path.display()
                    )));
                }
            } else if !parts.is_empty() {
                if bytes.is_empty() {
                    return Err(Error::other(format!(
                        "empty {}; run mise run agents:sync",
                        path.display()
                    )));
                }
                eprintln!(
                    "warning: {} differs; review it, then run mise run agents:sync",
                    path.display()
                );
            }
        }
        Ok(())
    }

    pub fn claude_rules(&self, home: &Path, entries: &[Entry<Plugin>]) -> io::Result<()> {
        if self.claude.is_none() {
            return Ok(());
        }
        let markets = Markets::read(home)?;
        let rules = home.join(".claude/rules");
        let default = home.join(".claude/plugins/marketplaces");
        let owned = |target: &Path| {
            let path = rules.join(target);
            !path.components().any(|c| c == Component::ParentDir)
                && path.file_name().is_some_and(|s| s == "rules")
                && (path.starts_with(&default)
                    || markets.0.values().any(|l| path.starts_with(&l.root)))
        };
        let mut links = BTreeMap::new();
        let mut missing = false;
        for e in entries
            .iter()
            .filter(|e| e.harnesses.contains(&Harness::Claude))
        {
            let Some(root) = markets.root(&e.item)? else {
                missing = true;
                continue;
            };
            let target = root.join("rules");
            if fragments(&root, &target)?.is_empty() {
                continue;
            }
            let path = rules.join(e.item.key());
            if path.parent() != Some(&rules) {
                return Err(Error::other("Invalid link name"));
            }
            if path.is_symlink() {
                if !owned(&fs::read_link(&path)?) {
                    return Err(Error::other("Unmanaged Claude rule link"));
                }
            } else if path.try_exists()? {
                return Err(Error::other("Existing Claude rule is not a link"));
            }
            links.insert(path, target);
        }
        private(&rules)?;
        for (path, target) in &links {
            if path.is_symlink() {
                let old = fs::read_link(path)?;
                if old == *target {
                    continue;
                }
                if !owned(&old) {
                    return Err(Error::other("Changed Claude rule link"));
                }
                fs::remove_file(path)?;
            }
            symlink(target, path)?;
        }
        if missing {
            eprintln!("Kept old rule links; missing marketplace checkout");
            return Ok(());
        }
        for child in fs::read_dir(&rules)? {
            let path = child?.path();
            if path.is_symlink() && !links.contains_key(&path) && owned(&fs::read_link(&path)?) {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }
}
