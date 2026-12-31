use super::*;
use time::{
    OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339, macros::format_description,
};

#[derive(Deserialize)]
pub(super) struct Snapshot {
    hostname: String,
    time: String,
    #[serde(default)]
    pub(super) id: String,
    pub(super) short_id: String,
    pub(super) tags: Vec<String>,
    paths: Vec<PathBuf>,
    summary: Option<Summary>,
}

#[derive(Deserialize)]
struct Summary {
    data_added_packed: Option<serde_json::Number>,
}

struct LocalArchive {
    files: Vec<PathBuf>,
    size: u64,
    modified: OffsetDateTime,
    counts: Counts,
}

fn iso(date: OffsetDateTime) -> io::Result<String> {
    date.to_offset(UtcOffset::UTC)
        .format(format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .map_err(Error::other)
}

impl Job {
    pub(super) fn snapshots(&self) -> io::Result<Vec<(OffsetDateTime, Snapshot)>> {
        let host =
            String::from_utf8(output(&mut Command::new("/bin/hostname"))?).map_err(Error::other)?;
        let host = host.trim();
        let all: Vec<Snapshot> = serde_json::from_slice(&command_output(
            self.restic().args([
                "snapshots",
                "--no-lock",
                "--no-cache",
                "--json",
                "--host",
                host,
            ]),
            Some("list snapshots"),
        )?)?;
        let mut snapshots = vec![];
        for snapshot in all {
            if snapshot.short_id.is_empty() {
                return Err(Error::other("Missing restic snapshot ID."));
            }
            let date = OffsetDateTime::parse(&snapshot.time, &Rfc3339).map_err(Error::other)?;
            if snapshot.hostname == host {
                snapshots.push((date, snapshot));
            }
        }
        snapshots.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
        Ok(snapshots)
    }

    fn local_archive(&self) -> io::Result<Option<LocalArchive>> {
        if !checked(&self.dir, true)? {
            return Ok(None);
        }
        let _lock = archive_lock(&self.dir, std::thread::sleep)?;
        let files = self.exported()?;
        let Some(latest) = files.last() else {
            return Ok(None);
        };
        Ok(Some(LocalArchive {
            modified: modified(latest)?.into(),
            counts: verify(latest)?,
            size: latest.metadata()?.len(),
            files,
        }))
    }

    pub(super) fn health(&mut self) -> io::Result<()> {
        let archive = self.local_archive()?;
        let local = archive.as_ref().map(|a| a.modified);
        let mut problems = vec![];
        let now = OffsetDateTime::now_utc();
        let stale = |date: OffsetDateTime| now - date > time::Duration::hours(48);
        if !self.dir.join("enabled").try_exists()? {
            problems.push("schedule disabled".to_owned());
        }
        if !self.config.try_exists()? {
            problems.push("remote not configured".into());
        } else {
            let history_enabled = self.dir.join("codex-history").try_exists()?;
            let snapshots = self.snapshots()?;
            if let Some(archive) = &archive {
                let _lock = archive_lock(&self.dir, std::thread::sleep)?;
                let files = self.exported()?;
                let changed = || Error::other("archive changed during health check; retry");
                let latest = files.last().ok_or_else(changed)?.metadata()?;
                if files != archive.files
                    || latest.len() != archive.size
                    || OffsetDateTime::from(latest.modified()?) != archive.modified
                {
                    return Err(changed());
                }
            }
            for tag in ["transcripts", "codex-history", "transcript-recovery"] {
                let mut matches = snapshots
                    .iter()
                    .filter(|(_, s)| s.tags.iter().any(|t| t == tag));
                let last = matches.next();
                if let Some((date, snapshot)) = last {
                    let added = snapshot
                        .summary
                        .as_ref()
                        .and_then(|s| s.data_added_packed.as_ref())
                        .map_or_else(|| "unknown".into(), ToString::to_string);
                    self.report.push_str(&format!(
                        "{tag}: {} snapshots; latest {} {}; added {added} bytes\n",
                        matches.count() + 1,
                        snapshot.short_id,
                        iso(*date)?
                    ));
                }
                if tag == "transcript-recovery" {
                    continue;
                }
                if tag == "codex-history" && !history_enabled {
                    if last.is_some() {
                        problems.push("Codex history disabled".into());
                    }
                    continue;
                }
                if self.verified {
                    let confirmed = match self.receipt_id(tag)? {
                        Some(id) => snapshots
                            .iter()
                            .any(|(date, s)| s.id == id && s.tags == [tag] && !stale(*date)),
                        // Legacy history receipts have a day but no ID.
                        None if tag == "codex-history" => match last {
                            Some((date, _)) => is_today((*date).into())?,
                            None => false,
                        },
                        None => true,
                    };
                    if !confirmed {
                        problems.push(format!("{tag} missing or stale for the recorded upload"));
                    }
                }
                match last {
                    Some((date, snapshot)) if !stale(*date) => {
                        if tag == "transcripts"
                            && ((!snapshot.paths.contains(&self.archives)
                                && !archive.as_ref().is_some_and(|a| {
                                    a.files.iter().all(|file| snapshot.paths.contains(file))
                                }))
                                || local.is_some_and(|mtime| *date < mtime))
                        {
                            problems.push("latest archive not backed up".into());
                        }
                    }
                    _ => problems.push(format!("{tag} missing or stale")),
                }
            }
        }
        if local.is_none_or(stale) {
            problems.push("local archive missing or stale".into());
        }
        if let Some(archive) = archive {
            let Counts { session, message } = archive.counts;
            self.report.push_str(&format!(
                "Local {}: {session} conversations, {message} messages.\n",
                iso(archive.modified)?
            ));
            if archive.files.len() > 2 {
                problems.push("an older archive has more than the latest one".into());
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(Error::other(problems.join("; ")))
        }
    }
}
