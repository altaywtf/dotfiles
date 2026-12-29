use super::{
    Action, DISABLED, DirBuilderExt, Failure, Outcome, Path, PathBuf, Scheduler, checked, fail, fs,
};
mod kickstart;
mod status;
const LABEL: &str = "local.dotfiles.software-update";

impl Scheduler<'_> {
    fn require(&self, program: &str, args: &[&str]) -> Outcome {
        let result = self.query(program, args)?;
        match result.code {
            Some(0) => Ok(result.stdout),
            code => {
                let code = code.unwrap_or(1) as u8;
                Err((
                    code,
                    format!(
                        "{program} {} exited {code}: {}",
                        args.join(" "),
                        result.stderr.trim()
                    ),
                ))
            }
        }
    }

    fn daemon(&self) -> Result<(String, PathBuf), Failure> {
        let output = self.require("/usr/bin/id", &["-un", &self.uid.to_string()])?;
        let user = output.trim();
        if user.is_empty()
            || !user
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err(fail("unsupported LaunchDaemon user"));
        }
        let label = format!("{LABEL}.{user}");
        Ok((
            format!("system/{label}"),
            self.daemons.join(format!("{label}.plist")),
        ))
    }

    pub(super) fn launchd(&self, action: Action) -> Outcome {
        let domain = format!("gui/{}", self.uid);
        let service = format!("{domain}/{LABEL}");
        let plist = self
            .home
            .join(format!("Library/LaunchAgents/{LABEL}.plist"));
        let logs = self.home.join("Library/Logs/dotfiles");
        let log = logs.join("software-update.log");
        let current = self.query("launchctl", &["print", &service])?;
        let loaded = current.code == Some(0);
        match action {
            Action::Enable => {
                let profile = crate::inspect(self.home).map_err(|e| (3, e.to_string()))?;
                if profile.pending.is_some() {
                    return Err((
                        3,
                        "profile switch pending; resume before enabling updates".into(),
                    ));
                }
                if profile.recorded.is_none() {
                    return Err((
                        3,
                        "profile marker is missing or unsafe; run ./dotfiles apply first".into(),
                    ));
                }
                let (system, file) = self.daemon()?;
                if file.try_exists().map_err(fail)? {
                    return Err(fail(format!(
                        "system updater already enrolled: {system}; use its launchctl commands"
                    )));
                }
                if plist.is_symlink() {
                    return Err(fail("the managed scheduler plist must not be a symlink"));
                }
                if !matches!(checked(&plist, false), Ok(true)) {
                    return Err(fail(
                        "apply the managed scheduler plist as its owning user first",
                    ));
                }
                let path = plist.to_str().ok_or_else(|| fail("invalid plist path"))?;
                super::check_job(&plist, true)?;
                if loaded {
                    current.stdout.lines().try_for_each(super::check_runner)?;
                }
                self.require("plutil", &["-lint", path])?;
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(logs)
                    .map_err(fail)?;
                self.begin(b"enable")?;
                self.require("launchctl", &["enable", &service])?;
                if !loaded {
                    self.require("launchctl", &["bootstrap", &domain, path])?;
                }
                self.require("launchctl", &["print", &service])?;
                let mut report = String::from(
                    "Software maintenance enabled: every six hours on the hour, local time, and on login/load.",
                );
                if loaded {
                    report.push_str("\nExisting job retained. To load changed plist settings, disable then enable after updates finish.");
                }
                Ok(report)
            }
            Action::Disable => {
                let disabled = self.require("launchctl", &["disable", &service]);
                let stopped = if loaded {
                    self.require("launchctl", &["bootout", &service])
                } else {
                    Ok(String::new())
                };
                if let Err(error) = stopped {
                    return match disabled {
                        Err(first) => super::with_problem(Err(first), error),
                        Ok(_) => Err(error),
                    };
                }
                disabled?;
                let (system, _) = self.daemon()?;
                if self.query("launchctl", &["print", &system])?.code == Some(0) {
                    return Err(fail(format!(
                        "system updater still enrolled: {system}; have an administrator disable it"
                    )));
                }
                Ok(DISABLED.into())
            }
            Action::Run => {
                if loaded {
                    self.require("launchctl", &["kickstart", &service])?;
                } else {
                    self.kickstart_daemon()?;
                }
                Ok(format!(
                    "Update requested; launchd keeps one instance. Log: {}",
                    log.display()
                ))
            }
            Action::Status => {
                if loaded {
                    let report = self.job_status(&service, &plist, &log, Some(&current.stdout))?;
                    super::check_job(&plist, true)
                        .map_err(|(_, msg)| fail(format!("{report}\n{msg}")))?;
                    Ok(report)
                } else {
                    let (system, file) = self.daemon()?;
                    let reply = self.query("launchctl", &["print", &system])?;
                    self.job_status(
                        &system,
                        &file,
                        &log,
                        (reply.code == Some(0)).then_some(&reply.stdout),
                    )
                }
            }
        }
    }
}
