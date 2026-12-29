use super::{Outcome, Path, Scheduler, checked, fail, fs};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use time::{Date, Duration, OffsetDateTime, UtcOffset};
use toml::value::{Datetime, Offset};

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Plist {
    program_arguments: Vec<String>,
    #[serde(default)]
    environment_variables: Value,
}

fn compare(loaded: &str, rendered: &str) -> Option<Vec<String>> {
    let plist: Plist = serde_json::from_str(rendered).ok()?;
    let mut arguments = None;
    let mut environment = None;
    let mut lines = loaded.lines();
    while let Some(line) = lines.next() {
        let section = line.trim_start();
        let target = match section {
            "arguments = {" => &mut arguments,
            "environment = {" => &mut environment,
            _ => continue,
        };
        let close = format!("{}}}", &line[..line.len() - section.len()]);
        let mut entries = vec![];
        loop {
            let item = lines.next()?;
            if item == close {
                break;
            }
            entries.push(item.trim());
        }
        *target = Some(entries);
    }
    let mut drift = vec![];
    if arguments? != plist.program_arguments {
        drift.push("ProgramArguments differ between the loaded job and the on-disk plist".into());
    }
    let loaded: BTreeMap<_, _> = environment
        .unwrap_or_default()
        .into_iter()
        .filter_map(|line| line.split_once(" => "))
        .collect();
    let expected = plist.environment_variables.as_object();
    let mut mismatch = |key: &str| {
        drift.push(format!(
            "EnvironmentVariables.{key} differs between the loaded job and the on-disk plist"
        ));
    };
    if let Some(expected) = expected {
        for (key, value) in expected {
            if let Some(text) = value.as_str()
                && loaded.get(key.as_str()).copied() != Some(text)
            {
                mismatch(key);
            }
        }
    }
    // Only updater-owned keys can establish removal; launchd injects other entries.
    for key in [
        "PATH",
        "HOMEBREW_NO_UPGRADE_QUIT_CASKS",
        "HOMEBREW_NO_INSTALL_CLEANUP",
        "GIT_TERMINAL_PROMPT",
        "NO_COLOR",
    ] {
        if loaded.contains_key(key) && expected.is_none_or(|vars| !vars.contains_key(key)) {
            mismatch(key);
        }
    }
    Some(drift)
}

fn timestamp(text: &str) -> Option<OffsetDateTime> {
    let parsed = text.parse::<Datetime>().ok()?;
    let date = parsed.date?;
    let clock = parsed.time?;
    let offset = match parsed.offset? {
        Offset::Z => UtcOffset::UTC,
        Offset::Custom { minutes } => {
            UtcOffset::from_whole_seconds(i32::from(minutes) * 60).ok()?
        }
    };
    Date::from_calendar_date(date.year.into(), date.month.try_into().ok()?, date.day)
        .ok()?
        .with_hms_nano(
            clock.hour,
            clock.minute,
            clock.second?,
            clock.nanosecond.unwrap_or_default(),
        )
        .ok()
        .map(|t| t.assume_offset(offset))
}

fn warning(receipt: Option<&str>, now: OffsetDateTime) -> Option<&'static str> {
    let Some(raw) = receipt else {
        return Some("no update receipt exists; inspect the log if a scheduled run was due");
    };
    let reference = serde_json::from_str::<Value>(raw).ok().and_then(|data| {
        data["finishedAt"]
            .as_str()
            .or_else(|| data["startedAt"].as_str())
            .and_then(timestamp)
    });
    match reference {
        None => Some("update receipt is unreadable; inspect the log"),
        Some(t) if now - t > Duration::hours(13) => Some(
            "update receipt is older than 13 hours; the scheduler may be failing before the wrapper runs (inspect the log)",
        ),
        _ => None,
    }
}

fn failures(log: &str) -> Vec<String> {
    let mut steps = vec![];
    let mut checks = vec![];
    let mut summary = false;
    for line in log.lines().map(str::trim) {
        if line.starts_with("―― ") && line.ends_with(" - Summary ――") {
            steps.clear();
            summary = true;
        }
        if summary
            && let Some(step) = line.strip_suffix(": FAILED")
            && !step.is_empty()
            && !step.contains(':')
            && step.chars().count() <= 80
            && steps.len() < 10
            && !steps.contains(&step)
        {
            steps.push(step);
        }
        if let Some(check) = line.strip_prefix("hygiene warning: failed: ")
            && checks.len() < 10
        {
            let text = format!(
                "Failed check: {}",
                check.chars().take(200).collect::<String>()
            );
            if !checks.contains(&text) {
                checks.push(text);
            }
        }
    }
    steps
        .into_iter()
        .map(|s| format!("Failed step: {s}"))
        .chain(checks)
        .collect()
}

impl Scheduler<'_> {
    pub(super) fn job_status(
        &self,
        service: &str,
        plist: &Path,
        log: &Path,
        loaded: Option<&str>,
    ) -> Outcome {
        let mut lines = vec![
            format!("Scheduler: {service}"),
            format!("Log: {}", log.display()),
        ];
        let receipt = self.receipt()?;
        if let Some(text) = &receipt {
            lines.push(text.trim_end().to_owned());
        }
        if checked(log, false).unwrap_or(false)
            && let Ok(text) = fs::read_to_string(log)
        {
            lines.extend(failures(&text));
        }
        let Some(loaded) = loaded else {
            lines.push("software maintenance is not loaded in the GUI or system domain".into());
            return Err(fail(lines.join("\n")));
        };
        lines.push(loaded.trim_end().into());
        if let Some(message) = warning(receipt.as_deref(), OffsetDateTime::now_utc()) {
            lines.push(format!("WARNING: {message}"));
        }
        if !plist.try_exists().map_err(fail)? {
            lines.push(format!(
                "WARNING: managed plist missing at {}; apply dotfiles to render it.",
                plist.display()
            ));
        } else {
            let path = plist.to_str().ok_or_else(|| fail("invalid plist path"))?;
            let rendered = self.query("plutil", &["-convert", "json", "-o", "-", path])?;
            let comparison = if rendered.code == Some(0) {
                compare(loaded, &rendered.stdout)
            } else {
                None
            };
            match comparison {
                None => lines.push("Could not compare the loaded job with the on-disk plist; inspect both manually.".into()),
                Some(drift) if drift.is_empty() => lines.push("Loaded job arguments and environment match the on-disk plist (schedule and working directory are not compared).".into()),
                Some(drift) => {
                    lines.extend(drift.into_iter().map(|s| format!("WARNING: {s}")));
                    lines.push(if service.starts_with("system/") {
                        "Reload required: wait for the job to be idle, then have the host's provisioning reload the system updater."
                    } else {
                        "Reload required: wait for the job to be idle, then run ./dotfiles schedule disable and ./dotfiles schedule enable."
                    }.into());
                }
            }
        }
        let report = lines.join("\n");
        loaded
            .lines()
            .try_for_each(super::super::check_runner)
            .map_err(|(_, msg)| fail(format!("{report}\n{msg}")))?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_boundary_and_invalid_dates() {
        let now = timestamp("2026-09-07T12:00:00.001Z").unwrap();
        assert_eq!(timestamp("2026-09-07T14:00:00.001+02:00"), Some(now));
        assert_eq!(
            warning(Some(r#"{"startedAt":"2026-09-06T23:00:00.001Z"}"#), now),
            None
        );
        assert!(
            warning(Some(r#"{"startedAt":"2026-09-06T23:00:00Z"}"#), now)
                .unwrap()
                .contains("13 hours")
        );
        assert_eq!(
            warning(
                Some(r#"{"startedAt":"invalid","finishedAt":"2026-09-07T11:00:00Z"}"#),
                now
            ),
            None
        );
        for invalid in [
            "not json",
            r#"{"startedAt":42}"#,
            r#"{"finishedAt":"2026-02-30T12:00:00Z"}"#,
        ] {
            assert!(warning(Some(invalid), now).unwrap().contains("unreadable"));
        }
        assert!(warning(None, now).unwrap().contains("no update receipt"));
        for fresh in [
            r#"{"finishedAt":"2026-09-07T06:30:00Z"}"#,
            r#"{"finishedAt":"2026-09-06T23:30:00Z"}"#,
            r#"{"state":"running","startedAt":"2026-09-07T11:00:00Z"}"#,
        ] {
            assert_eq!(warning(Some(fresh), now), None);
        }
        assert!(
            warning(Some(r#"{"finishedAt":"2026-09-06T22:00:00Z"}"#), now)
                .unwrap()
                .contains("older than 13 hours")
        );
    }

    #[test]
    fn comparison_uses_only_job_arguments_and_explicit_environment() {
        let loaded = "arguments = {\n/checkout/dotfiles\n--yes\n}\n\
            environment = {\nPATH => local\nGIT_TERMINAL_PROMPT => 0\nNO_COLOR => 1\nXPC_SERVICE_NAME => job\n}\n\
            inherited environment = {\nSSH_AUTH_SOCK => socket\n}\n\
            default environment = {\nPATH => system\n}";
        let disk = serde_json::json!({
            "ProgramArguments":["/checkout/dotfiles","--yes"],
            "EnvironmentVariables":{"PATH":"local","GIT_TERMINAL_PROMPT":"0","NO_COLOR":"1","XPC_SERVICE_NAME":"job"},
            "WorkingDirectory":"/elsewhere","StartCalendarInterval":[{"Hour":3,"Minute":0}]
        });
        let mut inherited = disk.clone();
        inherited["EnvironmentVariables"]["SSH_AUTH_SOCK"] = "socket".into();
        let disk = disk.to_string();
        assert_eq!(compare(loaded, &disk), Some(vec![]));
        for (comparison, message) in [
            (
                compare(&loaded.replace("--yes", "--dry-run"), &disk),
                "ProgramArguments differ",
            ),
            (
                compare(&loaded.replace("NO_COLOR => 1", "NO_COLOR => 0"), &disk),
                "EnvironmentVariables.NO_COLOR differs",
            ),
            (
                compare(loaded, &inherited.to_string()),
                "EnvironmentVariables.SSH_AUTH_SOCK differs",
            ),
        ] {
            let drift = comparison.unwrap();
            assert_eq!(drift.len(), 1);
            assert!(drift[0].contains(message));
        }
        assert_eq!(compare("garbage without blocks", &disk), None);
        assert_eq!(compare(loaded, "null"), None);
        assert_eq!(
            compare(loaded, r#"{"ProgramArguments":"not-a-list"}"#),
            None
        );
    }

    #[test]
    fn compare_legacy_and_native_argv_without_inherited_environment() {
        for prefix in [
            vec!["node", "/my repo/maintenance/run.ts"],
            vec!["/my repo/dotfiles"],
        ] {
            let mut args = prefix;
            args.extend(["software-update", "--", "topgrade"]);
            let disk = serde_json::json!({"ProgramArguments":args,"EnvironmentVariables":{"PATH":"expected"}}).to_string();
            let loaded = format!(
                "\targuments = {{\n{}\n\t}}\n\tenvironment = {{\nPATH => expected\n\t}}\n\tinherited environment = {{\nPATH => ignored\n\t}}",
                args.join("\n")
            );
            assert_eq!(compare(&loaded, &disk), Some(vec![]));
            assert_eq!(
                compare(
                    &loaded
                        .replace("expected", "other")
                        .replace("my repo", "old"),
                    &disk
                )
                .unwrap()
                .len(),
                2
            );
            assert_eq!(compare(&loaded, "{}"), None);
            assert_eq!(compare("\targuments = {\nunclosed", &disk), None);
        }
    }
}
