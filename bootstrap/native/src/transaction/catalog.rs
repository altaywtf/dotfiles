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
    pub(super) ignored_skills: bool,
    pub(super) layers: Vec<&'static str>,
    pub plugins: Category<Plugin>,
    pub mcps: Category<Server>,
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
    if plugins {
        allowed.push(Harness::Grok);
    }
    let bad_list =
        || Error::other("harnesses must be a unique non-empty subset of supported clients");
    let mut list: Vec<Harness> = serde_json::from_value(value).map_err(|_| bad_list())?;
    list.sort_unstable();
    if list.is_empty()
        || list.windows(2).any(|p| p[0] == p[1])
        || list.iter().any(|h| !allowed.contains(h))
    {
        return Err(bad_list());
    }
    Ok(list)
}

pub(crate) fn plugin(mut value: Value) -> io::Result<Entry<Plugin>> {
    let invalid = || Error::other("expected a marketplace source and a safe plugin name");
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
    if !fields.contains_key("marketplaceId") {
        return Err(Error::other("plugin needs a marketplaceId for this source"));
    }
    let item: Plugin = serde_json::from_value(value).map_err(|_| invalid())?;
    if !name(&item.marketplace_id) {
        return Err(Error::other("marketplaceId must be a safe name"));
    }
    if !name(&item.name) {
        return Err(invalid());
    }
    Ok(Entry { item, harnesses })
}

fn server(mut value: Value) -> io::Result<Entry<Server>> {
    let bad_name = || Error::other("expected safe MCP name and url strings");
    let fields = value.as_object_mut().ok_or_else(bad_name)?;
    let harnesses = harnesses(fields.remove("harnesses"), false)?;
    let Some(Value::String(id)) = fields.remove("name") else {
        return Err(bad_name());
    };
    if !name(&id) {
        return Err(bad_name());
    }
    let bad = |reason: &str| Error::other(format!("{id} {reason}"));
    if let Some(oauth) = fields.get("oauth") {
        let fields = oauth
            .as_object()
            .ok_or_else(|| bad("oauth must be an object"))?;
        if fields
            .keys()
            .any(|key| !matches!(key.as_str(), "clientId" | "callbackPort"))
        {
            return Err(bad(
                "oauth has unsupported keys; expected clientId and callbackPort",
            ));
        }
        if !oauth["clientId"].as_str().is_some_and(token) {
            return Err(bad("oauth clientId must match [A-Za-z0-9._-]+"));
        }
        if !oauth["callbackPort"]
            .as_u64()
            .is_some_and(|port| (1024..=65535).contains(&port))
        {
            return Err(bad(
                "oauth callbackPort must be an integer from 1024 to 65535",
            ));
        }
    }
    if let Some(helper) = fields.get("headersHelper") {
        if harnesses != [Harness::Claude] {
            return Err(bad(r#"headersHelper needs harnesses ["claude"]"#));
        }
        if fields.contains_key("oauth") {
            return Err(bad("cannot set both oauth and headersHelper"));
        }
        if !helper.as_str().is_some_and(|p| {
            (p.starts_with("~/") || Path::new(p).is_absolute())
                && !p.chars().any(char::is_whitespace)
        }) {
            return Err(bad(
                "headersHelper must be an absolute or ~/ path without whitespace",
            ));
        }
    }
    let remote: Remote = serde_json::from_value(value).map_err(|_| bad_name())?;
    let url = Url::parse(&remote.url).map_err(|_| bad("url is not a URL"))?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(bad("url must use https without embedded credentials"));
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
        return Err(Error::other("expected an array"));
    };
    let mut seen = BTreeSet::new();
    rows.into_iter()
        .map(|row| {
            let entry = decode(row)?;
            if !seen.insert(entry.item.key()) {
                return Err(Error::other(format!(
                    "{} is defined more than once",
                    entry.item.key()
                )));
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
                    return Err(Error::other(format!(
                        "{} is defined more than once with conflicting settings",
                        entry.item.key()
                    )));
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
    let bytes =
        fs::read(path).map_err(|e| Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    serde_json::from_slice(&bytes).map_err(|e| {
        let reason = if e.is_data() {
            "expected an object"
        } else {
            "invalid JSON"
        };
        Error::other(format!(
            "{}:{}:{}: {reason}",
            path.display(),
            e.line(),
            e.column()
        ))
    })
}

pub fn load(repo: &Path, home: &Path, profile: Selection) -> io::Result<Catalog> {
    if profile == Selection::Agent {
        return Err(Error::other(
            "Dedicated accounts do not manage agent catalogs",
        ));
    }
    let facts = profile.facts();
    let mut layers: Fields = read(&repo.join("agents/layers.json"))?;
    let mut plugins = Category {
        entries: Vec::new(),
        overlay: Overlay::Absent,
    };
    let mut mcps = Category {
        entries: Vec::new(),
        overlay: Overlay::Absent,
    };
    let mut selected_layers = Vec::new();
    for (key, enabled) in [
        ("base", true),
        ("devbox", facts.devbox),
        ("workstation", facts.workstation),
        ("personal", facts.personal),
    ] {
        let context = |reason: &str| Error::other(format!("agents/layers.json: {key}: {reason}"));
        let value = layers.remove(key).ok_or_else(|| context("Missing key"))?;
        let mut layer: Fields =
            serde_json::from_value(value).map_err(|_| context("expected an object"))?;
        let p = parse(layer.remove("plugins"), plugin)
            .map_err(|e| context(&format!("plugins: {e}")))?;
        let m = parse(layer.remove("mcps"), server).map_err(|e| context(&format!("mcps: {e}")))?;
        if !layer.is_empty() {
            return Err(context("unsupported keys; expected mcps, plugins"));
        }
        if enabled {
            selected_layers.push(key);
            plugins.add(p)?;
            mcps.add(m)?;
        }
    }
    if !layers.is_empty() {
        return Err(Error::other("agents/layers.json: unsupported layers"));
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
    let mut ignored_skills = false;
    let local = repo.join("agents/local.json");
    if checked(&local, false)? {
        let mut fields: Fields = read(&local)?;
        let context = |e: Error| Error::other(format!("{}: {e}", local.display()));
        plugins
            .local(fields.remove("plugins"), plugin)
            .map_err(context)?;
        mcps.local(fields.remove("mcps"), server).map_err(context)?;
        ignored_skills = fields
            .remove("skills")
            .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty));
        if !fields.is_empty() {
            return Err(context(Error::other(
                "unsupported keys; expected mcps, plugins",
            )));
        }
    }
    let mut ids = BTreeMap::new();
    for entry in &plugins.entries {
        let p = &entry.item;
        if let Some(id) = ids.insert(&p.marketplace, &p.marketplace_id)
            && id != &p.marketplace_id
        {
            return Err(Error::other(format!(
                "Marketplace is registered as both {id} and {}",
                p.marketplace_id
            )));
        }
    }
    Ok(Catalog {
        plugins,
        mcps,
        ignored_skills,
        layers: selected_layers,
    })
}
