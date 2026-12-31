use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
pub mod journal;
pub mod ledger;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq, Ord, PartialOrd)]
#[serde(rename_all = "lowercase")]
pub enum Harness {
    Claude,
    Codex,
    Opencode,
    Grok,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct Entry<T> {
    #[serde(flatten)]
    pub item: T,
    pub harnesses: Vec<Harness>,
}

pub trait Identity {
    fn key(&self) -> String;
}

pub struct Plan<T> {
    removals: Vec<Entry<T>>,
    applied: Vec<Entry<T>>,
    retained: Vec<Entry<T>>,
}

fn subset<T: Clone>(entry: &Entry<T>, keep: impl FnMut(&Harness) -> bool) -> Option<Entry<T>> {
    let harnesses: Vec<_> = entry.harnesses.iter().copied().filter(keep).collect();
    (!harnesses.is_empty()).then(|| Entry {
        item: entry.item.clone(),
        harnesses,
    })
}

fn index<T: Identity>(entries: &[Entry<T>]) -> Result<BTreeMap<String, &[Harness]>, &'static str> {
    let mut by_key = BTreeMap::new();
    for entry in entries {
        if entry.harnesses.is_empty()
            || !entry.harnesses.windows(2).all(|pair| pair[0] < pair[1])
            || by_key
                .insert(entry.item.key(), entry.harnesses.as_slice())
                .is_some()
        {
            return Err("Expected unique entries with nonempty, ordered harnesses");
        }
    }
    Ok(by_key)
}

impl<T: Identity + Clone> Plan<T> {
    pub fn new(
        previous: &[Entry<T>],
        selected: &[Entry<T>],
        available: &[Harness],
    ) -> Result<Self, &'static str> {
        index(previous)?;
        let desired = index(selected)?;
        let applied = selected
            .iter()
            .filter_map(|e| subset(e, |h| available.contains(h)))
            .collect();
        let mut removals = Vec::new();
        let mut retained = Vec::new();
        for old in previous {
            let wanted = desired.get(&old.item.key()).copied().unwrap_or_default();
            removals.extend(subset(old, |h| !wanted.contains(h)));
            retained.extend(subset(old, |h| {
                wanted.contains(h) && !available.contains(h)
            }));
        }
        Ok(Self {
            removals,
            applied,
            retained,
        })
    }

    pub fn removals(&self) -> &[Entry<T>] {
        &self.removals
    }

    pub fn next_lock(
        self,
        deferred: &BTreeSet<(String, Harness)>,
    ) -> Result<Vec<Entry<T>>, &'static str> {
        let mut pending = deferred.clone();
        let mut entries = self.applied;
        let mut positions: BTreeMap<_, _> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.item.key(), i))
            .collect();
        let postponed = self
            .removals
            .iter()
            .filter_map(|old| subset(old, |h| pending.remove(&(old.item.key(), *h))))
            .collect::<Vec<_>>();
        if !pending.is_empty() {
            return Err("Cannot defer a removal outside the plan");
        }
        for entry in postponed.into_iter().chain(self.retained) {
            let key = entry.item.key();
            if let Some(i) = positions.get(&key) {
                let harnesses = &mut entries[*i].harnesses;
                harnesses.extend(entry.harnesses);
                harnesses.sort_unstable();
            } else {
                positions.insert(key, entries.len());
                entries.push(entry);
            }
        }
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Harness::*;

    impl Identity for u8 {
        fn key(&self) -> String {
            self.to_string()
        }
    }

    fn entries(bits: u8, width: usize) -> Vec<Entry<u8>> {
        (0..(6 / width) as u8)
            .filter_map(|item| {
                let harnesses: Vec<_> = [Claude, Codex, Opencode]
                    .into_iter()
                    .take(width)
                    .enumerate()
                    .filter_map(|(i, h)| {
                        (bits & (1 << (item as usize * width + i)) != 0).then_some(h)
                    })
                    .collect();
                (!harnesses.is_empty()).then_some(Entry { item, harnesses })
            })
            .collect()
    }

    fn pairs(entries: &[Entry<u8>]) -> BTreeSet<(String, Harness)> {
        entries
            .iter()
            .flat_map(|e| e.harnesses.iter().map(|h| (e.item.key(), *h)))
            .collect()
    }

    #[test]
    fn every_pair_survives_deferral_and_retry() {
        // Six bits: three names across two clients, then two names across three.
        for width in [2, 3] {
            check_matrix(width);
        }
    }

    fn check_matrix(width: usize) {
        let entries = |bits| entries(bits, width);
        for before in 0..64 {
            let previous = entries(before);
            for after in 0..64 {
                let mut selected = entries(after);
                selected.reverse();
                let stale = pairs(&entries(before & !after));
                for mask in 0..1 << width {
                    let available = entries(mask).pop().map(|e| e.harnesses).unwrap_or_default();
                    let mut delay = before & !after;
                    loop {
                        let deferred = pairs(&entries(delay));
                        let plan = Plan::new(&previous, &selected, &available).unwrap();
                        assert_eq!(pairs(plan.removals()), stale);
                        let lock = plan.next_lock(&deferred).unwrap();
                        let present = (0..6)
                            .step_by(width)
                            .fold(0, |bits, _| (bits << width) | mask);
                        let wanted = after & (before | present);
                        assert_eq!(
                            lock.len(),
                            lock.iter().map(|e| e.item).collect::<BTreeSet<_>>().len()
                        );
                        assert_eq!(
                            pairs(&lock).len(),
                            lock.iter().map(|e| e.harnesses.len()).sum::<usize>()
                        );
                        assert_eq!(pairs(&lock), pairs(&entries(wanted | delay)));
                        let retry = Plan::new(&lock, &selected, &available).unwrap();
                        assert_eq!(pairs(retry.removals()), deferred);
                        if delay == 0 {
                            assert_eq!(retry.next_lock(&BTreeSet::new()).unwrap(), lock);
                            break;
                        }
                        delay = (delay - 1) & before & !after;
                    }
                }
            }
        }
    }
}
