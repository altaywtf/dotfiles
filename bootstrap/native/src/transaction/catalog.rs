use crate::ownership::{Entry, Harness, Identity};
use crate::{Selection, checked};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Error};
use std::path::Path;
use url::Url;

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plugin {
    pub name: String,
    pub marketplace: String,
    pub marketplace_id: String,
}

impl Identity for Plugin {
    fn key(&self) -> String {
        format!("{}@{}", self.name, self.marketplace_id)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct OAuth {
    pub client_id: String,
    pub callback_port: u16,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Remote {
    pub url: String,
    pub headers_helper: Option<String>,
    pub oauth: Option<OAuth>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Transport {
    Http(Remote),
    Paper(std::path::PathBuf),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub name: String,
    pub transport: Transport,
}

impl Identity for Server {
    fn key(&self) -> String {
        self.name.clone()
    }
}

#[derive(Debug, PartialEq)]
pub enum Overlay {
    Absent,
    Preserve,
    Replace(Vec<String>),
}

pub struct Category<T> {
    pub entries: Vec<Entry<T>>,
    pub overlay: Overlay,
}

pub struct Catalog {
    pub plugins: Category<Plugin>,
    pub mcps: Category<Server>,
}

fn invalid() -> Error {
    Error::other("Invalid agent catalog or local overlay")
}

fn token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn component(s: &str) -> bool {
    token(s) && s.as_bytes()[0].is_ascii_alphanumeric()
}

pub(crate) fn name(s: &str) -> bool {
    component(s) && !matches!(s, "constructor" | "prototype" | "__proto__")
}

fn marketplace(s: &str) -> bool {
    if Path::new(s).is_absolute() {
        return true;
    }
    if s.chars().any(char::is_whitespace) {
        return false;
    }
    if let Some((user, host_path)) = s.split_once('@')
        && token(user)
        && !user.starts_with('-')
        && let Some((host, path)) = host_path.split_once(':')
        && token(host)
        && !path.is_empty()
    {
        return true;
    }
    Url::parse(s).is_ok_and(|u| {
        u.has_host()
            && u.password().is_none()
            && (u.scheme() == "ssh" || u.scheme() == "https" && u.username().is_empty())
    })
}

fn harnesses(value: Option<Value>, plugins: bool) -> io::Result<Vec<Harness>> {
    let mut allowed = vec![Harness::Claude, Harness::Codex];
    if plugins {
        allowed.push(Harness::Opencode);
    }
    let Some(value) = value else {
        return Ok(allowed);
    };
    let mut list: Vec<Harness> = serde_json::from_value(value).map_err(|_| invalid())?;
    list.sort_unstable();
    if list.is_empty()
        || list.windows(2).any(|p| p[0] == p[1])
        || list.iter().any(|h| !allowed.contains(h))
    {
        return Err(invalid());
    }
    Ok(list)
}

pub(crate) fn plugin(mut value: Value) -> io::Result<Entry<Plugin>> {
    let fields = value.as_object_mut().ok_or_else(invalid)?;
    let harnesses = harnesses(fields.remove("harnesses"), true)?;
    let source = fields
        .get("marketplace")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    if let Some((owner, repo)) = source.split_once('/')
        && component(owner)
        && component(repo)
    {
        let id = repo.to_owned();
        fields.entry("marketplaceId").or_insert(Value::String(id));
    } else if !marketplace(source) {
        return Err(invalid());
    }
    let item: Plugin = serde_json::from_value(value).map_err(|_| invalid())?;
    if !name(&item.name) || !name(&item.marketplace_id) {
        return Err(invalid());
    }
    Ok(Entry { item, harnesses })
}

fn server(mut value: Value) -> io::Result<Entry<Server>> {
    let fields = value.as_object_mut().ok_or_else(invalid)?;
    let harnesses = harnesses(fields.remove("harnesses"), false)?;
    let Some(Value::String(id)) = fields.remove("name") else {
        return Err(invalid());
    };
    if !name(&id)
        || ["oauth", "headersHelper"]
            .iter()
            .any(|key| fields.get(*key).is_some_and(Value::is_null))
    {
        return Err(invalid());
    }
    let remote: Remote = serde_json::from_value(value).map_err(|_| invalid())?;
    let url = Url::parse(&remote.url).map_err(|_| invalid())?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || remote.headers_helper.as_ref().is_some_and(|p| {
            harnesses != [Harness::Claude]
                || remote.oauth.is_some()
                || !(p.starts_with("~/") || Path::new(p).is_absolute())
                || p.chars().any(char::is_whitespace)
        })
        || remote
            .oauth
            .as_ref()
            .is_some_and(|o| !token(&o.client_id) || o.callback_port < 1024)
    {
        return Err(invalid());
    }
    Ok(Entry {
        item: Server {
            name: id,
            transport: Transport::Http(remote),
        },
        harnesses,
    })
}

fn parse<T: Identity>(
    value: Option<Value>,
    decode: fn(Value) -> io::Result<Entry<T>>,
) -> io::Result<Vec<Entry<T>>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let Value::Array(rows) = value else {
        return Err(invalid());
    };
    let mut seen = BTreeSet::new();
    rows.into_iter()
        .map(|row| {
            let entry = decode(row)?;
            if !seen.insert(entry.item.key()) {
                return Err(invalid());
            }
            Ok(entry)
        })
        .collect()
}

impl<T: Identity + PartialEq> Category<T> {
    fn add(&mut self, entries: Vec<Entry<T>>) -> io::Result<()> {
        for entry in entries {
            if let Some(old) = self
                .entries
                .iter()
                .find(|e| e.item.key() == entry.item.key())
            {
                if old != &entry {
                    return Err(Error::other("Conflicting agent entries across layers"));
                }
            } else {
                self.entries.push(entry);
            }
        }
        Ok(())
    }

    fn local(
        &mut self,
        value: Option<Value>,
        decode: fn(Value) -> io::Result<Entry<T>>,
    ) -> io::Result<()> {
        self.overlay = if value.is_some() {
            let rows = parse(value, decode)?;
            let keys = rows.iter().map(|e| e.item.key()).collect();
            self.add(rows)?;
            Overlay::Replace(keys)
        } else {
            Overlay::Preserve
        };
        Ok(())
    }
}

type Fields = BTreeMap<String, Value>;

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
    serde_json::from_slice(&fs::read(path)?).map_err(|_| invalid())
}

pub fn load(repo: &Path, home: &Path, profile: Selection) -> io::Result<Catalog> {
    if profile == Selection::Agent {
        return Err(Error::other(
            "Dedicated accounts do not manage agent catalogs",
        ));
    }
    let facts = profile.facts();
    let mut layers: BTreeMap<String, Fields> = read(&repo.join("agents/layers.json"))?;
    let mut plugins = Category {
        entries: Vec::new(),
        overlay: Overlay::Absent,
    };
    let mut mcps = Category {
        entries: Vec::new(),
        overlay: Overlay::Absent,
    };
    for (key, enabled) in [
        ("base", true),
        ("devbox", facts.devbox),
        ("workstation", facts.workstation),
        ("personal", facts.personal),
    ] {
        let mut layer = layers.remove(key).ok_or_else(invalid)?;
        let p = parse(layer.remove("plugins"), plugin)?;
        let m = parse(layer.remove("mcps"), server)?;
        if !layer.is_empty() {
            return Err(invalid());
        }
        if enabled {
            plugins.add(p)?;
            mcps.add(m)?;
        }
    }
    if !layers.is_empty() {
        return Err(invalid());
    }
    let paper = home.join(".paper/bin/paper");
    if facts.personal && paper.try_exists()? {
        mcps.add(vec![Entry {
            item: Server {
                name: "paper".into(),
                transport: Transport::Paper(paper),
            },
            harnesses: vec![Harness::Claude, Harness::Codex],
        }])?;
    }
    let local = repo.join("agents/local.json");
    if checked(&local, false)? {
        let mut fields: Fields = read(&local)?;
        plugins.local(fields.remove("plugins"), plugin)?;
        mcps.local(fields.remove("mcps"), server)?;
        fields.remove("skills");
        if !fields.is_empty() {
            return Err(invalid());
        }
    }
    let mut ids = BTreeMap::new();
    for entry in &plugins.entries {
        let p = &entry.item;
        if ids
            .insert(&p.marketplace, &p.marketplace_id)
            .is_some_and(|id| id != &p.marketplace_id)
        {
            return Err(invalid());
        }
    }
    Ok(Catalog { plugins, mcps })
}
