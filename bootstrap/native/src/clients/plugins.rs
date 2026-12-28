use super::*;
use crate::catalog::{Category, Plugin};
use crate::ownership::{Entry, Identity, journal::Presence, ledger::Ledger};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

fn inventory(h: Harness, text: &str) -> Option<BTreeSet<String>> {
    let value: Value = serde_json::from_str(text).ok()?;
    match h {
        Harness::Claude => value
            .as_array()?
            .iter()
            .map(|row| Some(row.get("id")?.as_str()?.to_owned()))
            .collect(),
        Harness::Codex => value
            .get("installed")?
            .as_array()?
            .iter()
            .map(|row| {
                Some(format!(
                    "{}@{}",
                    row.get("name")?.as_str()?,
                    row.get("marketplaceName")?.as_str()?
                ))
            })
            .collect(),
        Harness::Opencode => None,
    }
}

impl Clients {
    fn plugin_command(&self, h: Harness, args: &[&str]) -> io::Result<()> {
        let reply = self.run(h, args)?;
        if reply.code == Some(0)
            || (h == Harness::Claude
                && args.get(1) == Some(&"uninstall")
                && [&reply.stdout, &reply.stderr].iter().any(|s| {
                    s.contains("not found in installed plugins")
                        || s.contains("is not installed in user scope")
                }))
        {
            return Ok(());
        }
        Err(Error::other(format!(
            "{h:?} plugin {} failed ({:?})",
            args[1], reply.code
        )))
    }

    pub fn plugins(
        &self,
        dir: &Path,
        repo: &Path,
        category: &Category<Plugin>,
        update: bool,
        rules: impl FnOnce(&[Entry<Plugin>]) -> io::Result<()>,
    ) -> io::Result<()> {
        let available = self.available();
        let ledger = Ledger::open(dir, repo, &category.entries, &category.overlay, &available)?;
        ledger.reconcile(
            |ledger| {
                let mut failure = None;
                for &h in &available {
                    if h == Harness::Opencode {
                        continue;
                    }
                    let selected: Vec<_> = category
                        .entries
                        .iter()
                        .filter(|e| e.harnesses.contains(&h))
                        .map(|e| &e.item)
                        .collect();
                    if selected.is_empty() {
                        continue;
                    }
                    let mut added = BTreeSet::new();
                    let mut failed = BTreeSet::new();
                    let run = |args: &[&str]| self.plugin_command(h, args);
                    for p in &selected {
                        if !added.insert(&p.marketplace) {
                            continue;
                        }
                        let result = run(&["plugin", "marketplace", "add", &p.marketplace])
                            .and_then(|_| {
                                if update
                                    && h == Harness::Codex
                                    && !Path::new(&p.marketplace).is_absolute()
                                {
                                    run(&["plugin", "marketplace", "upgrade", &p.marketplace_id])?;
                                }
                                Ok(())
                            });
                        if let Err(e) = result {
                            failed.insert(&p.marketplace);
                            failure.get_or_insert(e);
                        }
                    }
                    let installed = self
                        .run(h, &["plugin", "list", "--json"])
                        .ok()
                        .filter(|r| r.code == Some(0))
                        .and_then(|r| inventory(h, &r.stdout));
                    let mut upgrades = Vec::new();
                    for p in selected {
                        let key = p.key();
                        let before = match &installed {
                            None => Presence::Unknown,
                            Some(items) if items.contains(&key) => Presence::Present,
                            _ => Presence::Absent,
                        };
                        let verb = if h == Harness::Claude {
                            "install"
                        } else {
                            "add"
                        };
                        if let Err(e) =
                            ledger.install(p.clone(), h, before, || run(&["plugin", verb, &key]))
                        {
                            failure.get_or_insert(e);
                        } else if update && h == Harness::Claude && !failed.contains(&p.marketplace)
                        {
                            upgrades.push(key);
                        }
                    }
                    for key in upgrades {
                        if let Err(e) = run(&["plugin", "update", &key, "-y"]) {
                            failure.get_or_insert(e);
                        }
                    }
                }
                let mut entries = category.entries.clone();
                for entry in ledger.retained() {
                    if let Some(old) = entries
                        .iter_mut()
                        .find(|e| e.item.key() == entry.item.key())
                    {
                        old.harnesses.extend(&entry.harnesses);
                        old.harnesses.sort_unstable();
                        old.harnesses.dedup();
                    } else {
                        entries.push(entry.clone());
                    }
                }
                let result = rules(&entries);
                failure.map_or(result, Err)
            },
            |p, h| {
                let key = p.key();
                if h == Harness::Claude {
                    self.plugin_command(h, &["plugin", "uninstall", "-y", &key])
                } else {
                    self.plugin_command(h, &["plugin", "remove", &key])
                }
            },
        )
    }
}
