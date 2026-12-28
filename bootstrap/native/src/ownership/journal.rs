use super::{Entry, Harness, Identity};
use crate::{checked, transaction::store};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Error};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Attempted,
    Installed,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Presence {
    Present,
    Absent,
    Unknown,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Record<T> {
    pub state: State,
    pub entry: Entry<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkout: Option<PathBuf>,
}

pub struct Journal<T> {
    path: PathBuf,
    records: Vec<Record<T>>,
    managed: BTreeSet<(String, Harness)>,
}

fn single<T: Identity>(entry: &Entry<T>) -> io::Result<(String, Harness)> {
    let [harness] = entry.harnesses.as_slice() else {
        return Err(Error::other("Expected one harness per installation"));
    };
    Ok((entry.item.key(), *harness))
}

impl<T: Identity + Clone + Serialize + DeserializeOwned> Journal<T> {
    pub fn open(
        lock: &Path,
        previous: &[Entry<T>],
        validate: impl Fn(&Entry<T>) -> bool,
    ) -> io::Result<Self> {
        super::index(previous).map_err(Error::other)?;
        let managed = previous
            .iter()
            .flat_map(|e| e.harnesses.iter().map(|h| (e.item.key(), *h)))
            .collect::<BTreeSet<_>>();
        let mut name = lock.as_os_str().to_owned();
        name.push(".installs");
        let path = PathBuf::from(name);
        let mut records = Vec::new();
        if checked(&path, false)? {
            let saved: Vec<Record<T>> = serde_json::from_slice(&fs::read(&path)?)?;
            let mut seen = BTreeSet::new();
            for record in saved {
                let (key, harness) = single(&record.entry)?;
                if !validate(&record.entry)
                    || !seen.insert((key.clone(), harness))
                    || record.checkout.as_ref().is_some_and(|p| !p.is_absolute())
                {
                    return Err(Error::other("Invalid install recovery record"));
                }
                if !managed.contains(&(key, harness)) {
                    records.push(record);
                }
            }
        }
        Ok(Self {
            path,
            records,
            managed,
        })
    }

    pub fn records(&self) -> &[Record<T>] {
        &self.records
    }

    fn save(&mut self, records: Vec<Record<T>>) -> io::Result<()> {
        let mut bytes = serde_json::to_vec_pretty(&records)?;
        bytes.push(b'\n');
        let dir = self
            .path
            .parent()
            .ok_or_else(|| Error::other("Missing journal directory"))?;
        let name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| Error::other("Invalid journal name"))?;
        store(dir, name, &bytes)?;
        self.records = records;
        Ok(())
    }

    pub fn install(
        &mut self,
        entry: Entry<T>,
        checkout: Option<&Path>,
        before: Presence,
        operation: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let id = single(&entry)?;
        let position = self
            .records
            .iter()
            .position(|r| single(&r.entry).is_ok_and(|key| key == id));
        if self.managed.contains(&id)
            || before == Presence::Present
            || (before == Presence::Unknown
                && position.is_some_and(|i| self.records[i].state == State::Installed))
        {
            return operation();
        }
        let mut records = self.records.clone();
        let record = Record {
            entry,
            checkout: checkout.map(fs::canonicalize).transpose()?,
            state: State::Attempted,
        };
        let i = position.unwrap_or(records.len());
        if position.is_some() {
            records[i] = record;
        } else {
            records.push(record);
        }
        self.save(records)?;
        operation()?;
        if before == Presence::Absent {
            let mut confirmed = self.records.clone();
            confirmed[i].state = State::Installed;
            self.save(confirmed)?;
        }
        Ok(())
    }

    pub fn removed(&mut self, entry: &Entry<T>) -> io::Result<()> {
        let id = single(entry)?;
        let mut records = self.records.clone();
        records.retain(|r| single(&r.entry).is_ok_and(|key| key != id));
        if records.len() != self.records.len() {
            self.save(records)?;
        }
        Ok(())
    }

    pub fn finish(self) -> io::Result<()> {
        if checked(&self.path, false)? {
            fs::remove_file(self.path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Serialize, Deserialize)]
    struct Server {
        name: String,
    }
    impl Identity for Server {
        fn key(&self) -> String {
            self.name.clone()
        }
    }
    fn entry() -> Entry<Server> {
        Entry {
            item: Server {
                name: "example".into(),
            },
            harnesses: vec![Harness::Claude],
        }
    }

    #[test]
    fn read_existing_records_without_adopting_ambiguous_ownership() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("mcps.lock.json");
        let journal = tmp.path().join("mcps.lock.json.installs");
        let open = || Journal::<Server>::open(&path, &[], |e| e.item.name == "example");
        let record = r#"{"state":"installed","entry":{"name":"example","harnesses":["claude"]}}"#;
        fs::write(&journal, format!("[{record}]"))?;
        assert_eq!(open()?.records()[0].state, State::Installed);
        for bad in [
            format!("[{record},{record}]"),
            format!("[{record}]").replace("example", "../example"),
            format!("[{record}]").replace("installed", "started"),
            format!("[{record}]").replace("\"claude\"", "\"claude\",\"codex\""),
        ] {
            fs::write(&journal, &bad)?;
            assert!(open().is_err());
            assert_eq!(fs::read_to_string(&journal)?, bad);
        }
        Ok(())
    }

    #[test]
    fn absent_reinstall_requires_new_confirmation() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("mcps.lock.json");
        let open = || Journal::<Server>::open(&path, &[], |_| true);
        open()?.install(entry(), None, Presence::Absent, || Ok(()))?;
        assert_eq!(open()?.records()[0].state, State::Installed);
        let result = open()?.install(entry(), None, Presence::Absent, || {
            Err(Error::other("interrupted"))
        });
        assert!(result.is_err());
        assert_eq!(open()?.records()[0].state, State::Attempted);
        Ok(())
    }

    #[test]
    fn only_confirmed_new_installations_can_be_cleaned_up() -> io::Result<()> {
        for presence in [Presence::Absent, Presence::Unknown, Presence::Present] {
            for success in [true, false] {
                let tmp = tempfile::tempdir()?;
                let path = tmp.path().join("mcps.lock.json");
                let open = |previous: &[Entry<Server>]| {
                    Journal::open(&path, previous, |e| e.item.name == "example")
                };
                let mut journal = open(&[])?;
                let result = journal.install(entry(), Some(tmp.path()), presence, || {
                    let during = open(&[])?;
                    assert_eq!(
                        during.records().first().map(|r| r.state),
                        (presence != Presence::Present).then_some(State::Attempted)
                    );
                    if success {
                        Ok(())
                    } else {
                        Err(Error::other("interrupted"))
                    }
                });
                assert_eq!(result.is_ok(), success);
                let mut resumed = open(&[])?;
                let expected = match (presence, success) {
                    (Presence::Present, _) => None,
                    (Presence::Absent, true) => Some(State::Installed),
                    _ => Some(State::Attempted),
                };
                assert_eq!(resumed.records().first().map(|r| r.state), expected);
                assert!(open(&[entry()])?.records().is_empty());
                resumed.removed(&entry())?;
                assert!(open(&[])?.records().is_empty());
                resumed.finish()?;
                assert!(!tmp.path().join("mcps.lock.json.installs").exists());
            }
        }
        Ok(())
    }
}
