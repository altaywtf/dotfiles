use super::*;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

const ENABLED: &str = "enabled";
const DISCOVERY: &str = "codex-history-discovery";
const REQUIRED: &str = "codex-history";

struct OptIn {
    name: &'static str,
    /// Any of these keeps the opt-in active. Enrollment creates the first.
    markers: &'static [&'static str],
    /// Outlives the markers, so a later enrollment notices that the owner
    /// removed them.
    record: &'static str,
    /// Older versions kept no enrollment record. A prior upload or local
    /// staging directory with no opt-in requires an explicit owner decision.
    previous: &'static [&'static str],
}

const SCHEDULE: OptIn = OptIn {
    name: "Transcript schedule",
    markers: &[ENABLED],
    record: "enrolled",
    previous: &[
        "recall",
        "verification-pending",
        uploads::ARCHIVE.receipt,
        uploads::ARCHIVE.attempt,
        HISTORY.record,
        DISCOVERY,
        REQUIRED,
        "history-staging",
        uploads::HISTORY.receipt,
        uploads::HISTORY.attempt,
    ],
};

const HISTORY: OptIn = OptIn {
    name: "Codex history",
    markers: &[DISCOVERY, REQUIRED],
    record: "history-enrolled",
    previous: &[
        "history-staging",
        uploads::HISTORY.receipt,
        uploads::HISTORY.attempt,
    ],
};

impl Job {
    // Locks serialize writers. An owner can still withdraw consent or replace
    // the repository configuration while a writer waits or prepares a copy.
    pub(super) fn check_schedule(&self, history: bool) -> io::Result<()> {
        if !self.verified && self.destination.is_none() {
            return Ok(());
        }
        if !checked(&self.dir, true)? || !checked(&self.dir.join(ENABLED), false)? {
            return Err(Error::other("The transcript schedule is disabled."));
        }
        if history && !checked(&self.dir.join(REQUIRED), false)? {
            return Err(Error::other("Codex history was disabled."));
        }
        if let Some(config) = &self.destination
            && StoredFile::inspect(&self.config)? != *config
        {
            return Err(Error::other("The backup configuration changed; retry."));
        }
        Ok(())
    }

    /// The older commands accept any existing path here.
    fn require_config(&self) -> io::Result<()> {
        let mut usable = true;
        for dir in self.config.ancestors().skip(1).take(2) {
            usable &= checked(dir, true)?;
        }
        if !usable || !checked(&self.config, false)? || self.config.metadata()?.len() == 0 {
            return Err(Error::other(format!(
                "Configure encrypted transcript backups in {} first.",
                self.config.display()
            )));
        }
        Ok(())
    }

    pub(super) fn begin_scheduled_upload(&mut self) -> io::Result<()> {
        self.require_config()?;
        self.destination = Some(StoredFile::inspect(&self.config)?);
        self.check_schedule(false)
    }

    fn enrollment(&self, opt_in: &OptIn) -> io::Result<(bool, bool)> {
        let mut active = false;
        for marker in opt_in.markers {
            active |= checked(&self.dir.join(marker), false)?;
        }
        let recorded = checked(&self.dir.join(opt_in.record), false)?;
        if !active && recorded {
            return Err(Error::other(format!(
                "{} was disabled after enrollment. To resume it, its owner can create {}.",
                opt_in.name,
                self.dir.join(opt_in.markers[0]).display()
            )));
        }
        if !active {
            for name in opt_in.previous {
                if self.dir.join(name).try_exists()? {
                    return Err(Error::other(format!(
                        "{} may have been disabled. To opt in, its owner can create {}.",
                        opt_in.name,
                        self.dir.join(opt_in.markers[0]).display()
                    )));
                }
            }
        }
        Ok((active, recorded))
    }

    pub(super) fn enroll(&mut self, home: &Path, discover_history: bool) -> io::Result<()> {
        self.require_config()?;
        private_dir(&self.dir)?;
        // Do not race the promotion from discovery to required history, a
        // backup or another enrollment. No other operation holds both locks.
        let acquire = |name| {
            Lock::at(self.dir.join(name), Duration::ZERO, std::thread::sleep)
                .map_err(|e| Error::other(format!("Transcript state is busy or unavailable: {e}")))
        };
        let _history = acquire("history.lock")?;
        let _archive = acquire("lock")?;
        let requests = if discover_history {
            &[HISTORY, SCHEDULE][..]
        } else {
            &[SCHEDULE]
        };
        // Check every request first so that a refusal changes nothing.
        let states = requests
            .iter()
            .map(|request| self.enrollment(request))
            .collect::<io::Result<Vec<_>>>()?;
        let root = discover_history
            .then(|| self.history_root(home))
            .transpose()?;
        for (request, (active, recorded)) in requests.iter().zip(states) {
            // If interrupted, leave evidence before creating the opt-in.
            if !recorded {
                let data = match &root {
                    Some(root) if request.record == HISTORY.record => {
                        root.as_os_str().as_encoded_bytes()
                    }
                    _ => b"",
                };
                store(&self.dir, request.record, data)?;
            }
            if !active {
                store(&self.dir, request.markers[0], b"")?;
            }
            self.report.push_str(&format!(
                "{}: {}.\n",
                request.name,
                if active {
                    "already enrolled"
                } else {
                    "enrolled"
                }
            ));
        }
        Ok(())
    }

    pub(super) fn enrolled_history(&self) -> io::Result<bool> {
        checked(&self.dir.join(HISTORY.record), false)
    }

    pub(super) fn discovering_history(&self) -> io::Result<bool> {
        let discovering = checked(&self.dir.join(DISCOVERY), false)?;
        if discovering && !self.enrolled_history()? {
            return Err(Error::other("Missing Codex history enrollment record."));
        }
        Ok(discovering)
    }

    pub(super) fn history_root(&self, home: &Path) -> io::Result<PathBuf> {
        let root = std::env::var_os("CODEX_HOME")
            .filter(|root| !root.is_empty())
            .map_or_else(|| home.join(".codex"), PathBuf::from);
        if !root.is_absolute() {
            return Err(Error::other("Absolute CODEX_HOME required"));
        }
        let record = self.dir.join(HISTORY.record);
        // Path equality ignores trailing separators without resolving links
        // or assuming the directory exists when discovery is enabled.
        if self.enrolled_history()? && Path::new(OsStr::from_bytes(&fs::read(record)?)) != root {
            return Err(Error::other(
                "CODEX_HOME differs from the enrolled directory.",
            ));
        }
        Ok(root)
    }

    /// Selects the same files as `recall snapshot codex`.
    fn has_history(&mut self, home: &Path) -> io::Result<bool> {
        let root = self.history_root(home)?;
        let entries = match fs::read_dir(root) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            entries => entries?,
        };
        let (mut found, mut ignored) = (false, 0);
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if numbered(&name, "thread_history_", ".sqlite") && entry.file_type()?.is_file() {
                found = true;
            } else if name.starts_with("thread_history_") && name.ends_with(".sqlite") {
                ignored += 1;
            }
        }
        if ignored > 0 {
            self.report.push_str(&format!(
                "Ignored {ignored} Codex history entries that are not numbered database files.\n"
            ));
        }
        Ok(found)
    }

    /// Whether this run must collect history. Needs the history lock.
    pub(super) fn discover_history(&mut self, home: &Path) -> io::Result<bool> {
        let [discovery, required] = [DISCOVERY, REQUIRED].map(|marker| self.dir.join(marker));
        let discovering = self.discovering_history()?;
        let is_required = checked(&required, false)?;
        if !discovering && !is_required {
            self.report
                .push_str("Codex history is not enrolled. Backing up the archive only.\n");
            return Ok(false);
        }
        if !self.has_history(home)? {
            if is_required {
                return Err(Error::other("The required history database is missing."));
            }
            self.report
                .push_str("No Codex history database yet. Discovery stays on.\n");
            return Ok(false);
        }
        if discovering {
            // One rename makes the source required and ends discovery, so an
            // owner can still turn it off by removing a single marker.
            fs::rename(discovery, required)?;
        }
        Ok(true)
    }

    /// Callers record a successful backup from the exit status alone.
    pub(super) fn verified_run(&mut self, home: &Path) -> io::Result<()> {
        self.check_schedule(false)?;
        self.begin_scheduled_upload()?;
        let history = self.collect_history(home, Duration::from_secs(60), std::thread::sleep);
        // The sources are independent. Save the archive even without history.
        let archive = self.archive();
        let failures: Vec<_> = [("Codex history", history), ("Transcript archive", archive)]
            .into_iter()
            .filter_map(|(name, result)| Some(format!("{name}: {}", result.err()?)))
            .collect();
        if !failures.is_empty() {
            return Err(Error::other(format!(
                "{}; remote verification skipped",
                failures.join("; ")
            )));
        }
        self.check_schedule(false)?;
        self.health()?;
        self.check_schedule(false)
    }
}
