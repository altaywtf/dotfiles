use super::*;
use std::os::unix::fs::PermissionsExt;
use tempfile::TempPath;

#[derive(Deserialize)]
struct Snapshot {
    v: u64,
    histories: usize,
    unmapped: u64,
    unavailable: u64,
}

fn verified_files(dir: &Path, receipt: &Snapshot) -> io::Result<Vec<PathBuf>> {
    let invalid = || Error::other("Invalid Recall snapshot");
    if receipt.v != 1
        || receipt.histories == 0
        || !checked(dir, true)?
        || dir.metadata()?.mode() & 0o077 != 0
    {
        return Err(invalid());
    }
    let mut files = vec![];
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(invalid)?;
        if !(name == "thread_projects.sqlite" || numbered(name, "thread_history_", ".sqlite"))
            || !checked(&path, false)?
        {
            return Err(invalid());
        }
        let meta = path.metadata()?;
        if meta.mode() & 0o077 != 0 || meta.len() == 0 {
            return Err(invalid());
        }
        files.push(path);
    }
    files.sort();
    if files.len().checked_sub(1) != Some(receipt.histories)
        || files.last() != Some(&dir.join("thread_projects.sqlite"))
    {
        return Err(invalid());
    }
    Ok(files)
}

#[test]
fn only_complete_private_snapshots_can_be_uploaded() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    let receipt = Snapshot {
        v: 1,
        histories: 1,
        unmapped: 0,
        unavailable: 0,
    };
    let verify = || verified_files(dir, &receipt);
    for name in ["thread_history_2.sqlite", "thread_projects.sqlite"] {
        assert!(verify().is_err());
        store(dir, name, b"fixture").unwrap();
    }
    assert_eq!(verify().unwrap().len(), 2);
    for name in [
        "thread_history_3.sqlite",
        "state_1.sqlite",
        "thread_history_2.sqlite-wal",
    ] {
        store(dir, name, b"fixture").unwrap();
        assert!(verify().is_err());
        fs::remove_file(dir.join(name)).unwrap();
    }
    let map = dir.join("thread_projects.sqlite");
    fs::remove_file(&map).unwrap();
    std::os::unix::fs::symlink("thread_history_2.sqlite", &map).unwrap();
    assert!(verify().is_err());
}

impl Job {
    fn recover_collisions(&mut self, targets: &[PathBuf]) -> io::Result<()> {
        let mut collisions = Vec::new();
        for target in targets {
            if checked(target, false)? {
                collisions.push(target);
            }
        }
        if collisions.is_empty() {
            return Ok(());
        }
        let recovery = tempfile::Builder::new()
            .prefix("history-recovery-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&self.dir)?
            .keep();
        self.report.push_str(&format!(
            "History staging recovery directory: ~/.local/state/dotfiles/transcripts/{}\n",
            recovery.file_name().unwrap().to_string_lossy()
        ));
        for target in collisions {
            fs::rename(target, recovery.join(target.file_name().unwrap()))?;
        }
        Ok(())
    }

    pub(super) fn history(&mut self, home: &Path) -> io::Result<()> {
        let enabled = self.dir.join("codex-history").try_exists()?;
        if self.scheduled && !enabled {
            return Ok(());
        }
        if !enabled || !self.config.try_exists()? {
            return Err(Error::other(
                "Configure transcript backups and enable Codex history first.",
            ));
        }
        checked(&self.dir, true)?;
        let receipt = self.dir.join("history-uploaded");
        if self.scheduled && checked(&receipt, false)? && today(&receipt)? {
            return Ok(());
        }
        let _lock = Lock::at(
            self.dir.join("history.lock"),
            Duration::ZERO,
            std::thread::sleep,
        )?;
        let staging = self.dir.join("history-staging");
        private_dir(&staging)?;
        let work = tempfile::tempdir_in(&staging)?;
        let dir = work.path().join("snapshot");
        let snapshot: Snapshot = serde_json::from_slice(&output(
            Command::new("recall")
                .env("HOME", home)
                .args(["snapshot", "codex", "--to"])
                .arg(&dir),
        )?)?;
        let files = verified_files(&dir, &snapshot)?;
        let Snapshot {
            unmapped,
            unavailable,
            ..
        } = snapshot;
        let targets: Vec<_> = files
            .iter()
            .map(|file| staging.join(file.file_name().unwrap()))
            .collect();
        self.recover_collisions(&targets)?;
        let mut staged = Vec::new();
        for (file, target) in files.into_iter().zip(targets) {
            TempPath::try_from_path(file)?.persist_noclobber(&target)?;
            staged.push(TempPath::try_from_path(target)?);
        }
        work.close()?;
        output(
            self.restic()
                .args(["backup", "--tag", "codex-history"])
                .args(&staged),
        )?;
        store(&self.dir, "history-uploaded", b"")?;
        for file in staged {
            file.close()?;
        }
        self.report.push_str(&format!(
            "Uploaded verified Codex history: {unmapped} unmapped threads, {unavailable} unreadable state databases.\n"
        ));
        Ok(())
    }
}
