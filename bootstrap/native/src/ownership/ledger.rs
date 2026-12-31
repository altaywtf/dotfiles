use super::journal::{Journal, Presence, State};
use super::{Entry, Harness, Identity, Plan, index};
use crate::{
    catalog::{self, Overlay, Plugin},
    checked,
    transaction::store,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Error};
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize, Deserialize)]
pub struct Mcp {
    pub name: String,
}

impl Identity for Mcp {
    fn key(&self) -> String {
        self.name.clone()
    }
}

pub trait Item: Identity + Clone + Serialize + DeserializeOwned {
    const KIND: &'static str;
    const CLIENTS: &'static [Harness];
    fn valid(entry: &Entry<Self>) -> bool;
}

impl Item for Mcp {
    const KIND: &'static str = "mcps";
    const CLIENTS: &'static [Harness] = &[Harness::Claude, Harness::Codex];
    fn valid(entry: &Entry<Self>) -> bool {
        catalog::name(&entry.item.name) && entry.harnesses.iter().all(|h| Self::CLIENTS.contains(h))
    }
}

impl Item for Plugin {
    const KIND: &'static str = "plugins";
    const CLIENTS: &'static [Harness] = &[
        Harness::Claude,
        Harness::Codex,
        Harness::Opencode,
        Harness::Grok,
    ];
    fn valid(entry: &Entry<Self>) -> bool {
        serde_json::to_value(entry).is_ok_and(|v| catalog::plugin(v).is_ok())
    }
}

type Owners = BTreeMap<PathBuf, Vec<String>>;

fn merge<T: Item>(entries: &mut Vec<Entry<T>>, extra: Entry<T>) {
    if let Some(existing) = entries
        .iter_mut()
        .find(|e| e.item.key() == extra.item.key())
    {
        existing.harnesses.extend(extra.harnesses);
        existing.harnesses.sort_unstable();
        existing.harnesses.dedup();
    } else {
        entries.push(extra);
    }
}

pub struct Ledger<T> {
    dir: PathBuf,
    checkout: PathBuf,
    owners: Owners,
    local: BTreeSet<String>,
    initial: bool,
    available: Vec<Harness>,
    plan: Plan<T>,
    journal: Journal<T>,
    retained: Vec<Entry<T>>,
    previous: Vec<Entry<T>>,
}

impl<T: Item> Ledger<T> {
    pub fn open(
        dir: &Path,
        repo: &Path,
        selected: &[Entry<T>],
        overlay: &Overlay,
        available: &[Harness],
    ) -> io::Result<Self> {
        let label = if T::KIND == "mcps" { "MCP" } else { "plugin" };
        let invalid = || Error::other(format!("Invalid managed {label} lock"));
        let checkout = repo.canonicalize()?;
        let path = dir.join(format!("{}.lock.json", T::KIND));
        if !checked(dir, true)? || !selected.iter().all(T::valid) {
            return Err(invalid());
        }
        let saved = checked(&path, false)?;
        let mut previous: Vec<Entry<T>> = Vec::new();
        let mut owners = Owners::new();
        if saved {
            let mut data: Value =
                serde_json::from_slice(&fs::read(&path)?).map_err(|_| invalid())?;
            if data["version"] != 1 {
                return Err(invalid());
            }
            previous = serde_json::from_value(data[T::KIND].take()).map_err(|_| Error::other(format!("Invalid managed {label} lock: expected valid entries with explicit harness membership")))?;
            for entry in &mut previous {
                entry.harnesses.sort_unstable();
                if !T::valid(entry) {
                    return Err(Error::other(format!(
                        "Invalid managed {label} lock: expected safe names, sources and supported harnesses"
                    )));
                }
            }
            index(&previous).map_err(|reason| {
                Error::other(format!("Invalid managed {label} lock: {reason}"))
            })?;
            if let Some(value) = data.get_mut("overlays") {
                owners = serde_json::from_value(value.take()).map_err(|_| invalid())?;
                if owners.keys().any(|p| !p.is_absolute()) {
                    return Err(invalid());
                }
            }
        }
        let journal = Journal::open(&path, &previous, T::valid)?;
        for record in journal.records() {
            if record.state == State::Attempted {
                eprintln!(
                    "Unconfirmed install: {}:{}. Check manually before cleanup.",
                    record.entry.item.key(),
                    format!("{:?}", record.entry.harnesses[0]).to_ascii_lowercase()
                );
                continue;
            }
            if let Some(root) = &record.checkout {
                let names = owners.entry(root.clone()).or_default();
                let key = record.entry.item.key();
                if !names.contains(&key) {
                    names.push(key);
                }
            }
            merge(&mut previous, record.entry.clone());
        }
        let initial = !saved && previous.is_empty();
        let mut gone = Vec::new();
        for root in owners.keys() {
            if (root == &checkout && *overlay != Overlay::Preserve)
                || matches!(root.try_exists(), Ok(false))
            {
                gone.push(root.clone());
            }
        }
        for root in gone {
            owners.remove(&root);
        }
        let kept: BTreeSet<_> = owners.values().flatten().cloned().collect();
        let local = if let Overlay::Replace(names) = overlay {
            owners.insert(checkout.clone(), names.clone());
            names.iter().cloned().collect()
        } else {
            BTreeSet::new()
        };
        let (retained, active): (Vec<_>, Vec<_>) = previous
            .iter()
            .cloned()
            .partition(|entry| kept.contains(&entry.item.key()));
        let plan = Plan::new(&active, selected, available).map_err(Error::other)?;
        Ok(Self {
            dir: dir.into(),
            checkout,
            owners,
            local,
            initial,
            available: available.to_vec(),
            plan,
            journal,
            retained,
            previous,
        })
    }

    pub fn previous(&self) -> &[Entry<T>] {
        &self.previous
    }
    pub fn retained(&self) -> &[Entry<T>] {
        &self.retained
    }

    pub fn install(
        &mut self,
        item: T,
        harness: Harness,
        before: Presence,
        operation: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let local = self
            .local
            .contains(&item.key())
            .then_some(self.checkout.as_path());
        let entry = Entry {
            item,
            harnesses: vec![harness],
        };
        if !self
            .plan
            .applied
            .iter()
            .any(|e| e.item.key() == entry.item.key() && e.harnesses.contains(&harness))
            || !T::valid(&entry)
        {
            return Err(Error::other("Install outside selection"));
        }
        self.journal.install(entry, local, before, operation)
    }

    pub fn reconcile(
        mut self,
        apply: impl FnOnce(&mut Self) -> io::Result<()>,
        mut remove: impl FnMut(&T, Harness) -> io::Result<()>,
    ) -> io::Result<()> {
        apply(&mut self)?;
        if self.initial && !self.available.iter().any(|h| T::CLIENTS.contains(h)) {
            return Ok(());
        }
        let label = if T::KIND == "mcps" { "MCP" } else { "plugin" };
        if self.initial {
            println!(
                "Initializing managed {label} lock without removing existing {}",
                T::KIND
            );
        }
        let mut deferred = BTreeSet::new();
        let mut failure = None;
        for entry in self.plan.removals() {
            for &h in &entry.harnesses {
                if matches!(h, Harness::Opencode | Harness::Grok) {
                    continue;
                }
                if !self.available.contains(&h) {
                    println!("Skipping {h:?} {label} removal: client is not installed");
                    deferred.insert((entry.item.key(), h));
                    continue;
                }
                if let Err(e) = remove(&entry.item, h) {
                    failure.get_or_insert(e);
                    continue;
                }
                self.journal.removed(&Entry {
                    item: entry.item.clone(),
                    harnesses: vec![h],
                })?;
            }
        }
        if let Some(e) = failure {
            return Err(e);
        }
        let mut entries = self.plan.next_lock(&deferred).map_err(Error::other)?;
        for item in self.retained {
            merge(&mut entries, item);
        }
        let mut doc = json!({"version":1});
        doc[T::KIND] = serde_json::to_value(entries)?;
        if !self.owners.is_empty() {
            doc["overlays"] = serde_json::to_value(self.owners)?;
        }
        let mut bytes = serde_json::to_vec_pretty(&doc)?;
        bytes.push(b'\n');
        store(&self.dir, &format!("{}.lock.json", T::KIND), &bytes)?;
        self.journal.finish()
    }
}
