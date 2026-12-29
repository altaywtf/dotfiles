use super::{Action, DISABLED, Failure, Outcome, Reply, Scheduler, checked, fail};

const TIMER: &str = "dotfiles-software-update.timer";
const SERVICE: &str = "dotfiles-software-update.service";
const LOG: &str = "journalctl --user -u dotfiles-software-update";

fn disable(mut execute: impl FnMut(&[&str]) -> Outcome) -> Outcome {
    let failures: Vec<_> = [
        execute(&["disable", "--now", TIMER]),
        execute(&["stop", SERVICE]),
    ]
    .into_iter()
    .filter_map(|r| r.err().map(|(_, msg)| msg))
    .collect();
    if failures.is_empty() {
        Ok(DISABLED.into())
    } else {
        Err(fail(failures.join("\n")))
    }
}

fn require(command: &str, result: Reply) -> Outcome {
    if result.code == Some(0) {
        Ok(result.stdout)
    } else {
        Err(fail(format!(
            "{command} exited {}: {}",
            result.code.unwrap_or(1),
            result.stderr.trim()
        )))
    }
}

impl Scheduler<'_> {
    fn lingering(&self) -> Result<bool, Failure> {
        let result = self.query(
            "loginctl",
            &[
                "show-user",
                &self.uid.to_string(),
                "--property=Linger",
                "--value",
            ],
        )?;
        Ok(require("loginctl show-user", result)?.trim() == "yes")
    }

    fn systemctl(&self, args: &[&str]) -> Result<Reply, Failure> {
        self.query("systemctl", &[&["--user"][..], args].concat())
    }

    pub(super) fn systemd(&self, action: Action) -> Outcome {
        let execute = |args: &[&str]| {
            require(
                &format!("systemctl --user {}", args.join(" ")),
                self.systemctl(args)?,
            )
        };
        match action {
            Action::Enable => {
                for name in [TIMER, SERVICE] {
                    let path = self.home.join(".config/systemd/user").join(name);
                    if !checked(&path, false).map_err(fail)? {
                        return Err(fail(format!(
                            "missing {}; run ./dotfiles apply first (devbox --managed has no updater)",
                            path.display()
                        )));
                    }
                }
                super::check_job(&self.home.join(".config/systemd/user").join(SERVICE), false)?;
                if !self.lingering()? {
                    return Err(fail(
                        "unattended maintenance needs systemd lingering; have an administrator run: sudo loginctl enable-linger $(id -un)",
                    ));
                }
                self.begin(b"enable")?;
                execute(&["daemon-reload"])?;
                execute(&["enable", "--now", TIMER])?;
                Ok(format!(
                    "Software maintenance enabled: {TIMER} runs every six hours."
                ))
            }
            Action::Disable => disable(execute),
            Action::Run => {
                execute(&["start", "--no-block", SERVICE])?;
                Ok(format!(
                    "Update requested; systemd keeps one instance. Log: {LOG}"
                ))
            }
            Action::Status => self.timer_status(),
        }
    }

    fn timer_status(&self) -> Outcome {
        let enabled = self.systemctl(&["is-enabled", TIMER])?;
        let active = self.systemctl(&["is-active", TIMER])?;
        let next = self.systemctl(&["list-timers", "--no-pager", "--no-legend", TIMER])?;
        let last = self.systemctl(&[
            "show",
            "-p",
            "ExecMainStatus",
            "-p",
            "ExecMainExitTimestamp",
            "-p",
            "ExecStart",
            SERVICE,
        ])?;
        let state = |reply: &Reply, fallback: &str| {
            let text = reply.stdout.trim();
            if text.is_empty() { fallback } else { text }.to_owned()
        };
        let mut lines = vec![format!(
            "timer: {} ({})",
            state(&enabled, "unknown"),
            state(&active, "unknown")
        )];
        if !next.stdout.trim().is_empty() {
            lines.push(format!("next: {}", next.stdout.trim()));
        }
        // Keep command arguments out of the status report.
        let mut loaded = None;
        for line in last.stdout.trim().lines() {
            if let Some(command) = line.strip_prefix("ExecStart=") {
                loaded = command
                    .strip_prefix("{ path=")
                    .and_then(|s| s.split_once(" ; argv[]=").map(|(path, _)| path));
            } else {
                lines.push(format!("last {line}"));
            }
        }
        if let Some(receipt) = self.receipt()? {
            lines.push(format!("receipt: {}", receipt.trim()));
        }
        lines.push(format!("log: {LOG}"));
        let report = lines.join("\n");
        super::check_job(&self.home.join(".config/systemd/user").join(SERVICE), false)
            .and_then(|()| super::check_runner(loaded))
            .map_err(|(_, msg)| fail(format!("{report}\n{msg}")))?;
        if enabled.code != Some(0) || active.code != Some(0) {
            return Err(fail(format!(
                "{report}\n{TIMER} is {} and {}",
                state(&enabled, "not enabled"),
                state(&active, "not active")
            )));
        }
        for unit in [SERVICE, TIMER] {
            let reload = self.systemctl(&["show", "-p", "NeedDaemonReload", "--value", unit])?;
            match (reload.code, reload.stdout.trim()) {
                (Some(0), "no") => (),
                (Some(0), "yes") => {
                    return Err(fail(format!(
                        "{report}\n{unit} changed on disk; run systemctl --user daemon-reload and check status again"
                    )));
                }
                _ => {
                    return Err(fail(format!(
                        "{report}\nCannot read NeedDaemonReload for {unit}: {}",
                        reload.stderr.trim()
                    )));
                }
            }
        }
        match self.lingering() {
            Ok(true) => Ok(report),
            Ok(false) => Err(fail(format!(
                "{report}\nsystemd lingering is off; the timer stops at logout"
            ))),
            Err((code, message)) => Err((code, format!("{report}\n{message}"))),
        }
    }
}

#[test]
fn disable_reports_either_failure_and_always_attempts_both_commands() {
    let bin = tempfile::tempdir().unwrap();
    for failure in ["disable", "stop"] {
        for spawn_failure in [true, false] {
            let mut calls = vec![];
            let result = disable(|args| {
                calls.push(args.join(" "));
                if args[0] != failure {
                    return Ok(String::new());
                }
                let mut command = if spawn_failure {
                    std::process::Command::new(bin.path().join("missing"))
                } else {
                    let mut shell = std::process::Command::new("/bin/sh");
                    shell.args(["-c", "echo denied >&2; exit 9"]);
                    shell
                };
                let reply = super::capture(&mut command, "systemctl")
                    .map_err(|e| fail(format!("spawn failed: {e}")))?;
                require(args[0], reply)
            });
            let reason = if spawn_failure {
                "spawn failed"
            } else {
                "exited 9: denied"
            };
            assert!(result.unwrap_err().1.contains(reason));
            assert_eq!(
                calls,
                [
                    "disable --now dotfiles-software-update.timer",
                    "stop dotfiles-software-update.service",
                ]
            );
        }
    }
}
