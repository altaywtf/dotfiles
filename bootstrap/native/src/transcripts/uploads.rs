//! Restic saves a snapshot before it reports success, and also after it skips an
//! unreadable file. A verified run can only reuse a snapshot that lists every
//! file as it was when the interrupted upload began.
use super::*;
use serde::Serialize;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub(super) struct Source {
    tag: &'static str,
    /// Files of an upload without a receipt yet.
    pub(super) attempt: &'static str,
    pub(super) receipt: &'static str,
}

pub(super) const ARCHIVE: Source = Source {
    tag: "transcripts",
    attempt: "upload-attempt",
    receipt: "uploaded",
};

pub(super) const HISTORY: Source = Source {
    tag: "codex-history",
    attempt: "history-upload-attempt",
    receipt: "history-uploaded",
};

fn snapshot_id(value: &str) -> io::Result<&str> {
    if value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(value)
    } else {
        Err(Error::other("Missing or invalid Restic snapshot ID."))
    }
}

fn backup_id(output: &[u8]) -> io::Result<String> {
    #[derive(Deserialize)]
    struct Summary {
        message_type: String,
        snapshot_id: Option<String>,
    }
    let summary = serde_json::Deserializer::from_slice(output)
        .into_iter::<Summary>()
        .last()
        .transpose()?
        .filter(|record| record.message_type == "summary")
        .and_then(|record| record.snapshot_id)
        .unwrap_or_default();
    snapshot_id(&summary)?;
    Ok(summary)
}

/// Times are seconds and nanoseconds. Any write changes `changed`.
#[derive(Debug, PartialEq, Deserialize, Serialize)]
pub(super) struct StoredFile {
    path: PathBuf,
    size: u64,
    inode: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    /// Only compared within one run: Restic omits it and a reboot can change it.
    #[serde(skip)]
    device: u64,
}

impl StoredFile {
    pub(super) fn inspect(path: &Path) -> io::Result<Self> {
        if !checked(path, false)? {
            return Err(Error::other(format!("Missing {}", path.display())));
        }
        let meta = fs::symlink_metadata(path)?;
        Ok(Self {
            path: path.to_owned(),
            size: meta.len(),
            inode: meta.ino(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            device: meta.dev(),
        })
    }

    pub(super) fn verified(path: &Path) -> io::Result<(Self, Counts)> {
        let file = Self::inspect(path)?;
        Ok((file, verify(path)?))
    }
}

/// An attempt without usable files proves nothing about any snapshot.
fn recorded(attempt: &[u8]) -> Option<Vec<StoredFile>> {
    let files: Vec<StoredFile> = serde_json::from_slice(attempt).ok()?;
    let valid = |file: &StoredFile| file.path.is_absolute() && file.size > 0 && file.inode > 0;
    (!files.is_empty() && files.iter().all(valid)).then_some(files)
}

#[derive(Deserialize)]
#[serde(tag = "message_type", rename_all = "lowercase")]
enum Listed {
    Node(Node),
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Node {
    #[serde(rename = "type")]
    kind: String,
    path: PathBuf,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    inode: u64,
    mtime: String,
    ctime: String,
}

/// Whether a `restic ls --json` listing holds exactly `files`, sorted by path,
/// and their directories.
fn holds(listing: &[u8], files: &[StoredFile]) -> io::Result<bool> {
    let mut nodes = vec![];
    for line in serde_json::Deserializer::from_slice(listing).into_iter::<Listed>() {
        if let Listed::Node(node) = line? {
            match node.kind.as_str() {
                "dir" => (),
                "file" => nodes.push(node),
                _ => return Ok(false),
            }
        }
    }
    nodes.sort_by(|a, b| a.path.cmp(&b.path));
    if files.is_empty() || nodes.len() != files.len() {
        return Ok(false);
    }
    let stamp = |date: &str| {
        OffsetDateTime::parse(date, &Rfc3339)
            .map(|date| (date.unix_timestamp(), i64::from(date.nanosecond())))
            .map_err(Error::other)
    };
    for (node, file) in nodes.iter().zip(files) {
        if node.path != file.path
            || node.size != file.size
            || node.inode != file.inode
            || stamp(&node.mtime)? != file.modified
            || stamp(&node.ctime)? != file.changed
        {
            return Ok(false);
        }
    }
    Ok(true)
}

impl Job {
    fn find_snapshot(
        &self,
        tag: &str,
        started: SystemTime,
        files: &[StoredFile],
    ) -> io::Result<Option<String>> {
        for (date, snapshot) in self.snapshots()? {
            if date < OffsetDateTime::from(started) || snapshot.tags != [tag] {
                continue;
            }
            let id = snapshot_id(&snapshot.id)?;
            let listing = command_output(
                self.restic()
                    .args(["ls", "--no-lock", "--no-cache", "--json", id]),
                Some("list snapshot files"),
            )?;
            if holds(&listing, files)? {
                return Ok(Some(snapshot.id));
            }
        }
        Ok(None)
    }

    /// Records the receipt that an interrupted upload could not. Looks for the
    /// recorded files, or for `current` if the caller still has them. Fails if
    /// the repository cannot answer, so an outage never repeats an upload.
    pub(super) fn confirm_attempt(
        &mut self,
        source: &Source,
        current: Option<&[StoredFile]>,
    ) -> io::Result<bool> {
        let attempt = self.dir.join(source.attempt);
        if !checked(&attempt, false)? || !today(&attempt)? {
            return Ok(false);
        }
        let tag = source.tag;
        let Some(files) = recorded(&fs::read(&attempt)?) else {
            self.report.push_str(&format!(
                "The record of the interrupted {tag} upload is invalid. Uploading again.\n"
            ));
            return Ok(false);
        };
        let found = self
            .find_snapshot(tag, modified(&attempt)?, current.unwrap_or(&files))
            .map_err(|e| {
                Error::other(format!("Cannot confirm the interrupted {tag} upload: {e}"))
            })?;
        let Some(id) = found else {
            self.report.push_str(&format!(
                "The interrupted {tag} upload left no complete snapshot of these files. Uploading again.\n"
            ));
            return Ok(false);
        };
        self.acknowledge(source, &id)?;
        self.report.push_str(&format!(
            "The interrupted {tag} upload had finished as snapshot {id}.\n"
        ));
        Ok(true)
    }

    pub(super) fn backup(&self, source: &Source, files: &[StoredFile]) -> io::Result<()> {
        self.check_schedule(source.tag == HISTORY.tag)?;
        store(&self.dir, source.attempt, &serde_json::to_vec(files)?)?;
        let mut cmd = self.restic();
        cmd.args(["backup", "--tag", source.tag]);
        if self.verified {
            cmd.arg("--json");
        }
        let result = command_output(
            cmd.args(files.iter().map(|file| &file.path)),
            Some(&format!("{} upload", source.tag)),
        )?;
        let id = if self.verified {
            backup_id(&result)?
        } else {
            String::new()
        };
        self.acknowledge(source, &id)
    }

    fn acknowledge(&self, source: &Source, id: &str) -> io::Result<()> {
        self.check_schedule(source.tag == HISTORY.tag)?;
        // Earlier callers use only mtime. Their empty receipts still work.
        store(&self.dir, source.receipt, id.as_bytes())?;
        fs::remove_file(self.dir.join(source.attempt))
    }

    pub(super) fn receipt_id(&self, tag: &str) -> io::Result<Option<String>> {
        let source = if tag == HISTORY.tag { HISTORY } else { ARCHIVE };
        let receipt = self.dir.join(source.receipt);
        if !checked(&receipt, false)? || !self.covers_config(&receipt)? {
            return Err(Error::other(format!("Missing current {tag} receipt.")));
        }
        let id = fs::read_to_string(receipt)?;
        if id.is_empty() {
            return Ok(None);
        }
        snapshot_id(&id)?;
        Ok(Some(id))
    }
}

#[cfg(test)]
fn node(file: &StoredFile, kind: &str) -> serde_json::Value {
    let date = |(seconds, nanos): (i64, i64)| {
        (OffsetDateTime::from_unix_timestamp(seconds).unwrap() + time::Duration::nanoseconds(nanos))
            .to_offset(time::UtcOffset::from_hms(3, 0, 0).unwrap())
            .format(&Rfc3339)
            .unwrap()
    };
    serde_json::json!({"message_type":"node","struct_type":"node","name":"n","type":kind,
        "path":file.path,"size":file.size,"inode":file.inode,
        "mtime":date(file.modified),"ctime":date(file.changed)})
}

#[test]
fn only_a_complete_unchanged_listing_matches() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("recall-1.jsonl");
    fs::write(&path, "fixture").unwrap();
    let files = [StoredFile::inspect(&path).unwrap()];
    let check = |nodes: &[serde_json::Value], files: &[StoredFile]| {
        let mut text = concat!(
            r#"{"message_type":"snapshot","struct_type":"snapshot","id":"abc","paths":[]}"#,
            "\n",
            r#"{"message_type":"node","type":"dir","path":"/","mtime":"2026-01-01T00:00:00Z","ctime":"2026-01-01T00:00:00Z"}"#,
            "\n"
        )
        .to_owned();
        for node in nodes {
            text.push_str(&format!("{node}\n"));
        }
        holds(text.as_bytes(), files).unwrap()
    };
    let same = node(&files[0], "file");
    let with = |key: &str, value: serde_json::Value| {
        let mut other = same.clone();
        other[key] = value;
        other
    };
    assert!(check(std::slice::from_ref(&same), &files));
    assert!(!check(&[], &[]));
    for nodes in [
        vec![],
        vec![same.clone(), same.clone()],
        vec![same.clone(), with("type", "symlink".into())],
        vec![with("type", "symlink".into())],
        vec![with("path", "/other".into())],
        vec![with("size", 1.into())],
        vec![with("inode", 0.into())],
        vec![with("mtime", "2026-01-01T00:00:00Z".into())],
        vec![with("ctime", "2026-01-01T00:00:00Z".into())],
    ] {
        assert!(!check(&nodes, &files), "{nodes:?}");
    }
    assert!(holds(b"unexpected output", &files).is_err());
}

#[test]
fn attempts_need_metadata_of_safe_regular_files() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("recall-1.jsonl");
    assert!(StoredFile::inspect(&path).is_err());
    assert!(StoredFile::inspect(tmp.path()).is_err());
    fs::write(&path, "fixture").unwrap();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    assert!(StoredFile::inspect(&link).is_err());

    let valid = serde_json::to_value([StoredFile::inspect(&path).unwrap()]).unwrap();
    let parse = |value: &serde_json::Value| recorded(value.to_string().as_bytes());
    assert_eq!(parse(&valid).unwrap()[0].path, path);
    for (key, value) in [
        ("path", serde_json::json!("relative")),
        ("size", 0.into()),
        ("inode", 0.into()),
        ("changed", serde_json::Value::Null),
    ] {
        let mut invalid = valid.clone();
        invalid[0][key] = value;
        assert!(parse(&invalid).is_none(), "{key}");
    }
    for bytes in ["", "[]", "{}", "junk"] {
        assert!(recorded(bytes.as_bytes()).is_none(), "{bytes}");
    }
}
