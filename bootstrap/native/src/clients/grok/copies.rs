use crate::{
    catalog, checked,
    clients::rules::{digest, private},
    transaction::store,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Error, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Destination {
    Editor,
    Cli,
    ExistingCli,
}

impl Destination {
    fn parts(self) -> &'static [&'static str] {
        match self {
            Self::Editor => &[".cursor", "plugins", "local"],
            Self::Cli | Self::ExistingCli => &[".local", "share", "dotfiles", "grok"],
        }
    }

    pub(super) fn base(self, home: &Path) -> PathBuf {
        home.join(self.parts().iter().collect::<PathBuf>())
    }
}

#[derive(Clone)]
enum Node {
    Dir,
    File(Vec<u8>),
}

type Tree = BTreeMap<PathBuf, Node>;
type Receipt = BTreeMap<String, String>;

fn valid_name(name: &str) -> bool {
    catalog::name(name) && !name.contains(['/', '\\']) && Path::new(name).components().count() == 1
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn state_dir(home: &Path) -> PathBuf {
    home.join(".local/state/dotfiles/agents")
}

fn check_chain(home: &Path, parts: &[&str]) -> io::Result<bool> {
    let mut path = home.to_path_buf();
    for part in parts {
        path.push(part);
        if !checked(&path, true)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn ensure_chain(home: &Path, parts: &[&str]) -> io::Result<PathBuf> {
    let mut path = home.to_path_buf();
    for part in parts {
        path.push(part);
        private(&path)?;
    }
    Ok(path)
}

fn load_receipt(path: &Path, exists: bool) -> io::Result<Receipt> {
    if !exists {
        return Ok(Receipt::new());
    }
    let saved: Receipt = serde_json::from_slice(&fs::read(path)?)
        .map_err(|_| Error::other("Invalid Grok editor ownership receipt"))?;
    if saved
        .iter()
        .any(|(name, hash)| !valid_name(name) || !valid_digest(hash))
    {
        return Err(Error::other("Invalid Grok editor ownership receipt"));
    }
    Ok(saved)
}

fn read_tree(dir: &Path) -> io::Result<Tree> {
    if !checked(dir, true)? {
        return Err(Error::other(format!(
            "Missing Grok editor directory: {}",
            dir.display()
        )));
    }
    let mut tree = Tree::new();
    read_into(dir, Path::new(""), &mut tree)?;
    Ok(tree)
}

fn read_into(dir: &Path, prefix: &Path, tree: &mut Tree) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let rel = prefix.join(entry.file_name());
        let kind = fs::symlink_metadata(&path)?.file_type();
        if kind.is_symlink() {
            return Err(Error::other(format!("Unsafe symlink: {}", path.display())));
        } else if kind.is_dir() {
            if !checked(&path, true)? {
                return Err(Error::other(format!(
                    "Missing Grok editor directory: {}",
                    path.display()
                )));
            }
            tree.insert(rel.clone(), Node::Dir);
            read_into(&path, &rel, tree)?;
        } else if kind.is_file() {
            if !checked(&path, false)? {
                return Err(Error::other(format!(
                    "Missing Grok editor file: {}",
                    path.display()
                )));
            }
            tree.insert(rel, Node::File(fs::read(&path)?));
        } else {
            return Err(Error::other(format!("Unsafe path: {}", path.display())));
        }
    }
    Ok(())
}

fn tree_digest(tree: &Tree) -> String {
    let mut bytes = Vec::new();
    for (path, node) in tree {
        let path = path.as_os_str().as_encoded_bytes();
        match node {
            Node::Dir => {
                bytes.extend_from_slice(b"d\0");
                bytes.extend_from_slice(path);
                bytes.push(0);
            }
            Node::File(data) => {
                bytes.extend_from_slice(b"f\0");
                bytes.extend_from_slice(path);
                bytes.push(0);
                bytes.extend_from_slice(&(data.len() as u64).to_be_bytes());
                bytes.extend_from_slice(data);
            }
        }
    }
    digest(&bytes)
}

fn materialize(root: &Path, dest: Destination) -> io::Result<Tree> {
    if !root.is_absolute() || !checked(root, true)? {
        return Err(Error::other("Expected an absolute Grok plugin root"));
    }
    let manifest = root.join("plugin.json");
    if !checked(&manifest, false)? {
        return Err(Error::other(format!(
            "Missing Grok plugin manifest: {}",
            manifest.display()
        )));
    }
    let mut tree = Tree::new();
    tree.insert(
        PathBuf::from("plugin.json"),
        Node::File(fs::read(&manifest)?),
    );
    let skills = root.join("skills");
    if checked(&skills, true)? {
        tree.insert(PathBuf::from("skills"), Node::Dir);
        for (path, node) in read_tree(&skills)? {
            tree.insert(Path::new("skills").join(path), node);
        }
    }
    let rules = root.join("rules");
    if checked(&rules, true)? && dest == Destination::Editor {
        for (path, node) in read_tree(&rules)? {
            if path.components().count() != 1
                || path.extension().is_none_or(|extension| extension != "md")
            {
                continue;
            }
            let Node::File(bytes) = node else {
                continue;
            };
            let text = String::from_utf8(bytes)
                .map_err(|_| Error::other(format!("Invalid Grok rule: {}", path.display())))?;
            let body = text.replace("\r\n", "\n").replace('\r', "\n");
            let body = body.trim();
            if body.is_empty() {
                continue;
            }
            tree.entry(PathBuf::from("rules")).or_insert(Node::Dir);
            let output = Path::new("rules").join(path.with_extension("mdc"));
            tree.insert(
                output,
                Node::File(format!("---\nalwaysApply: true\n---\n\n{body}\n").into_bytes()),
            );
        }
    }
    let mcp = root.join("mcp.json");
    if checked(&mcp, false)? {
        let name = if dest == Destination::Editor {
            "mcp.json"
        } else {
            ".mcp.json"
        };
        tree.insert(PathBuf::from(name), Node::File(fs::read(&mcp)?));
    }
    Ok(tree)
}

fn write_tree(dir: &Path, tree: &Tree) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(dir)?;
    if !checked(dir, true)? {
        return Err(Error::other(format!(
            "Cannot stage Grok editor directory: {}",
            dir.display()
        )));
    }
    for (path, node) in tree {
        if path.is_absolute()
            || path
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err(Error::other("Invalid staged Grok editor path"));
        }
        let target = dir.join(path);
        match node {
            Node::Dir => {
                DirBuilder::new().mode(0o700).create(&target)?;
                checked(&target, true)?;
            }
            Node::File(data) => {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&target)?;
                file.write_all(data)?;
                drop(file);
                checked(&target, false)?;
            }
        }
    }
    Ok(())
}

fn current(target: &Path) -> io::Result<Option<String>> {
    if checked(target, true)? {
        Ok(Some(tree_digest(&read_tree(target)?)))
    } else {
        Ok(None)
    }
}

pub(super) fn sync(
    home: &Path,
    roots: &BTreeMap<String, PathBuf>,
    keep: &BTreeSet<String>,
    check: bool,
    dest: Destination,
) -> io::Result<()> {
    if !home.is_absolute() || !roots.keys().all(|name| valid_name(name)) {
        return Err(Error::other("Invalid Grok editor plugin location"));
    }
    let state = state_dir(home);
    let filename = match dest {
        Destination::Editor => "grok-editor.json",
        Destination::Cli | Destination::ExistingCli => "grok-cli.json",
    };
    let receipt = state.join(filename);
    let exists =
        check_chain(home, &[".local", "state", "dotfiles", "agents"])? && checked(&receipt, false)?;
    let mut saved = load_receipt(&receipt, exists)?;
    let existing_only = dest == Destination::ExistingCli;
    if saved.is_empty() && (existing_only || roots.is_empty()) {
        return Ok(());
    }
    let local = dest.parts();
    check_chain(home, local)?;
    let base = dest.base(home);
    let mut changes = Vec::new();
    for name in saved.keys().chain(
        roots
            .keys()
            .filter(|k| !existing_only && !saved.contains_key(*k)),
    ) {
        if keep.contains(name) {
            continue;
        }
        let target = base.join(name);
        let before = current(&target)?;
        let tree = roots.get(name).map(|p| materialize(p, dest)).transpose()?;
        let next = tree.as_ref().map(tree_digest);
        // An interrupted sync can install a copy without recording it.
        if before.is_some() && before != next && before.as_ref() != saved.get(name) {
            let reason = if saved.contains_key(name) {
                "modified"
            } else {
                "unmanaged"
            };
            return Err(Error::other(format!(
                "Kept {reason} Grok editor plugin: {}",
                target.display()
            )));
        }
        if before != next || next.as_ref() != saved.get(name) {
            changes.push((name.clone(), target, before, tree, next));
        }
    }
    if changes.is_empty() {
        return Ok(());
    }
    if check {
        return Err(Error::other(
            "Grok editor plugin drift; run mise run agents:sync",
        ));
    }
    ensure_chain(home, local)?;
    ensure_chain(home, &[".local", "state", "dotfiles", "agents"])?;
    for (name, target, before, tree, next) in changes {
        if before == next {
            // Only the receipt is stale, so leave the installed copy in place.
            if current(&target)? != before {
                return Err(Error::other("Grok editor plugin changed during sync"));
            }
            match next {
                Some(hash) => saved.insert(name, hash),
                None => saved.remove(&name),
            };
            store(&state, filename, &serde_json::to_vec(&saved)?)?;
            continue;
        }
        // Stage outside local so the editor never discovers a half-written plugin.
        let stage = tempfile::tempdir_in(base.parent().unwrap())?;
        let prepared = stage.path().join("new");
        let backup = stage.path().join("old");
        if let Some(tree) = tree {
            write_tree(&prepared, &tree)?;
            if current(&prepared)? != next {
                return Err(Error::other("Grok editor staging mismatch"));
            }
        }
        if current(&target)? != before {
            return Err(Error::other("Grok editor plugin changed during sync"));
        }
        if before.is_some() {
            fs::rename(&target, &backup)?;
        }
        let mut installed = false;
        let result = (|| {
            if let Some(hash) = next {
                fs::rename(&prepared, &target)?;
                installed = true;
                saved.insert(name, hash);
            } else {
                saved.remove(&name);
            }
            store(&state, filename, &serde_json::to_vec(&saved)?)
        })();
        if let Err(error) = result {
            if (installed && fs::rename(&target, &prepared).is_err())
                || (before.is_some() && fs::rename(&backup, &target).is_err())
            {
                return Err(Error::other(format!(
                    "{error}; recover Grok editor files in {}",
                    stage.keep().display()
                )));
            }
            return Err(error);
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "editor_tests.rs"]
mod tests;
