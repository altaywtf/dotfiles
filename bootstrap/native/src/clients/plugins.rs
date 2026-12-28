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

fn rule_entries(selected: &[Entry<Plugin>], ledger: &Ledger<Plugin>) -> Vec<Entry<Plugin>> {
    let mut entries = selected.to_vec();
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
    entries
}

#[test]
fn retained_rules_match_sync_without_rewriting_the_lock() -> io::Result<()> {
    use crate::catalog::Overlay;
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let path = root.join("plugins.lock.json");
    let saved=serde_json::json!({"version":1,"overlays":{(root.to_str().unwrap()):["local@kit"]},"plugins":[{"name":"local","marketplace":"example/kit","marketplaceId":"kit","harnesses":["codex"]}]}).to_string();
    std::fs::write(&path, &saved)?;
    let clients = Clients {
        claude: None,
        codex: Some("codex".into()),
        opencode: false,
    };
    let mut category = Category {
        entries: vec![],
        overlay: Overlay::Preserve,
    };
    let entries = clients.selected_rules(&root, &root, &category)?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].item.key(), "local@kit");
    category.overlay = Overlay::Replace(vec![]);
    assert!(clients.selected_rules(&root, &root, &category)?.is_empty());
    assert_eq!(std::fs::read_to_string(path)?, saved);
    Ok(())
}

impl Clients {
    pub(crate) fn selected_rules(
        &self,
        dir: &Path,
        repo: &Path,
        category: &Category<Plugin>,
    ) -> io::Result<Vec<Entry<Plugin>>> {
        if !crate::checked(dir, true)? {
            return Ok(category.entries.clone());
        }
        let ledger = Ledger::open(
            dir,
            repo,
            &category.entries,
            &category.overlay,
            &self.available(),
        )?;
        Ok(rule_entries(&category.entries, &ledger))
    }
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
        let diagnostic = format!("{}\n{}", reply.stderr, reply.stdout).to_ascii_lowercase();
        let reason = [
            "repository not found",
            "permission denied",
            "authentication failed",
            "connection refused",
            "timed out",
            "not installed",
            "not found",
        ]
        .into_iter()
        .find(|s| diagnostic.contains(s))
        .unwrap_or("client command failed");
        let action = if let ["plugin", "marketplace", verb, source] = args {
            let target = if source.contains(':') || source.starts_with('/') {
                "configured source"
            } else {
                source
            };
            format!("marketplace {verb} {target}")
        } else {
            args[1..].join(" ")
        };
        let code = reply
            .code
            .map_or_else(|| "signal".into(), |c| c.to_string());
        Err(Error::other(format!(
            "{h:?} plugin {action} (exit {code}): {reason}"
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
                let mut failures = Vec::new();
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
                            failures.push(e.to_string());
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
                            failures.push(e.to_string());
                            if let Some(old) = ledger.previous().iter().find(|entry| {
                                entry.harnesses.contains(&h)
                                    && entry.item.name == p.name
                                    && entry.item.marketplace == p.marketplace
                                    && entry.item.marketplace_id != p.marketplace_id
                            }) {
                                failures.push(format!(
                                    "{h:?}: marketplace ID changed from {} to {}. Check the marketplace list and follow docs/agents.md#marketplace-renames before retrying.",
                                    old.item.marketplace_id, p.marketplace_id
                                ));
                            }
                        } else if update && h == Harness::Claude && !failed.contains(&p.marketplace)
                        {
                            upgrades.push(key);
                        }
                    }
                    for key in upgrades {
                        if let Err(e) = run(&["plugin", "update", &key, "-y"]) {
                            failures.push(e.to_string());
                        }
                    }
                }
                let entries = rule_entries(&category.entries, ledger);
                if let Err(e) = rules(&entries) {
                    failures.push(e.to_string());
                }
                if failures.is_empty() {
                    Ok(())
                } else {
                    Err(Error::other(failures.join("\n")))
                }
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
