use crate::{checked, hygiene::expired, supervisor, transaction::store};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::{self, Error, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use time::{OffsetDateTime, macros::format_description};
mod alerts;

const JOB: &str = "software-update";
fn stamp(time: OffsetDateTime) -> String {
    time.format(format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    ))
    .expect("UTC timestamp")
}

fn directory(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    if !checked(path, true)? {
        return Err(Error::other("Missing update directory"));
    }
    Ok(())
}

struct Logs {
    dir: PathBuf,
    updates: PathBuf,
}
impl Logs {
    fn new(home: &Path) -> Self {
        let state = home.join(".local/state/dotfiles");
        Self {
            dir: if cfg!(target_os = "macos") {
                home.join("Library/Logs/dotfiles")
            } else {
                state.join("logs")
            },
            updates: state.join("updates"),
        }
    }

    fn rotate(&self, now: OffsetDateTime) -> io::Result<()> {
        directory(&self.dir)?;
        let live = self.dir.join("software-update.log");
        if checked(&live, false)? {
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
                .open(&live)?;
            let info = file.metadata()?;
            if info.len() > 0 {
                let timestamp = stamp(info.modified()?.into()).replace(':', "-");
                let archive = self.dir.join(format!("{JOB}-{timestamp}.log"));
                let mut copy = OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(archive)?;
                io::copy(&mut file, &mut copy)?;
                copy.sync_all()?;
                file.set_len(0)?;
            }
        }
        let cutoff = (now - time::Duration::days(6)).date().to_string();
        for item in fs::read_dir(&self.dir)? {
            let item = item?;
            if item
                .file_name()
                .to_str()
                .is_some_and(|s| expired(s, &cutoff))
                && item.file_type()?.is_file()
            {
                fs::remove_file(item.path())?;
            }
        }
        Ok(())
    }

    fn history(&self, record: &[u8]) -> io::Result<()> {
        directory(&self.dir)?;
        let file = self.dir.join(format!(
            "{JOB}-history-{}.log",
            OffsetDateTime::now_utc().date()
        ));
        checked(&file, false)?;
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            )
            .open(file)?
            .write_all(record)
    }

    fn receipt(&self, data: &Value) {
        let line = format!("{data}\n");
        println!("Update receipt: {data}");
        if let Err(e) = self.history(line.as_bytes()) {
            eprintln!("Could not append update history: {e}");
        }
        if let Err(e) = directory(&self.updates)
            .and_then(|_| store(&self.updates, "software-update.json", line.as_bytes()))
        {
            eprintln!("Could not write update receipt: {e}");
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn capabilities(ioreg: &str) -> Option<u64> {
    ioreg
        .split_once("\"System Capabilities\" = ")?
        .1
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[cfg(target_os = "macos")]
fn awake() -> bool {
    let start = std::time::SystemTime::now();
    await_wake(
        || {
            crate::clients::capture_for(
                Command::new("/usr/sbin/ioreg").args(["-n", "IOPMrootDomain", "-r", "-d1"]),
                "ioreg",
                Duration::from_secs(2),
            )
            .ok()
            .filter(|r| r.code == Some(0))
            .and_then(|r| capabilities(&r.stdout))
        },
        || start.elapsed().unwrap_or(Duration::MAX),
        std::thread::sleep,
    )
}

#[cfg(any(target_os = "macos", test))]
fn await_wake(
    mut probe: impl FnMut() -> Option<u64>,
    elapsed: impl Fn() -> Duration,
    mut wait: impl FnMut(Duration),
) -> bool {
    loop {
        let state = probe();
        if state.is_none_or(|n| n & 2 != 0) {
            return true;
        }
        if elapsed() >= Duration::from_secs(19800) {
            return false;
        }
        wait(Duration::from_secs(60));
    }
}

pub(super) fn run(home: &Path, command: &str, args: &[String]) -> Result<String, (u8, String)> {
    if !home.is_absolute() {
        return Err((2, "Absolute HOME required".into()));
    }
    #[cfg(target_os = "macos")]
    if !awake() {
        return Ok("The Mac never fully woke; skipping this update slot.".into());
    }
    let logs = Logs::new(home);
    let now = OffsetDateTime::now_utc();
    if let Err(e) = logs.rotate(now) {
        eprintln!("Could not rotate update logs: {e}");
    }
    let record = json!({"version":1,"job":JOB,"startedAt":stamp(now),"state":"running"});
    let destination = alerts::config(home);
    logs.receipt(&record);
    let out = supervisor::run(
        Command::new(command).args(args),
        &logs.updates.join("diagnostics"),
        Duration::from_secs(3600),
        Duration::from_secs(10),
    )
    .unwrap_or_else(|e| {
        eprintln!("Update command failed to execute: {e}");
        supervisor::Outcome {
            status: 127,
            reason: supervisor::Completion::Exited,
            survivors: Some(0),
            diagnostics: None,
        }
    });
    finish(&logs, record, out, |out| {
        alerts::notify(destination, &logs, out)
    })
}

fn finish(
    logs: &Logs,
    mut record: Value,
    mut out: supervisor::Outcome,
    notify: impl FnOnce(&supervisor::Outcome) -> &'static str,
) -> Result<String, (u8, String)> {
    if out.reason == supervisor::Completion::TimedOut {
        eprintln!("Update exceeded its execution deadline.");
        if let Some(path) = &out.diagnostics {
            eprintln!("Timeout diagnostics: {}", path.display());
        } else {
            eprintln!("Timeout diagnostics could not be saved.");
        }
        record["timedOut"] = true.into();
    }
    match out.survivors {
        None => eprintln!("Unable to verify child process cleanup"),
        Some(0) => (),
        Some(n) => {
            eprintln!("{n} update processes could not be stopped");
            record["survivors"] = n.into();
            if out.status == 0 {
                out.status = 1;
            }
        }
    }
    record["alert"] = notify(&out).into();
    record["exitCode"] = out.status.into();
    record["state"] = "finished".into();
    record["finishedAt"] = stamp(OffsetDateTime::now_utc()).into();
    logs.receipt(&record);
    if out.status == 0 {
        Ok("Software update finished".into())
    } else {
        Err((out.status, String::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotation_preserves_the_append_handle_and_six_day_boundary() -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let tmp = tempfile::tempdir()?;
        let logs = Logs::new(tmp.path());
        directory(&logs.dir)?;
        let now = time::macros::datetime!(2026-09-08 12:00 UTC);
        let active = logs.dir.join("software-update.log");
        let mut writer = OpenOptions::new()
            .create_new(true)
            .append(true)
            .mode(0o600)
            .open(&active)?;
        writeln!(writer, "previous run")?;
        writer.set_modified(now.into())?;
        let expired = logs.dir.join("hygiene-2026-09-01.log");
        let keep = logs.dir.join("hygiene-2026-09-02.log");
        let unrelated = logs.dir.join("another-app-2026-09-01.log");
        for path in [&expired, &keep, &unrelated] {
            fs::write(path, "keep")?;
        }
        logs.rotate(now)?;
        writeln!(writer, "new run")?;
        assert_eq!(active.metadata()?.ino(), writer.metadata()?.ino());
        assert_eq!(fs::read_to_string(active)?, "new run\n");
        assert_eq!(
            fs::read_to_string(
                logs.dir
                    .join("software-update-2026-09-08T12-00-00.000Z.log")
            )?,
            "previous run\n"
        );
        assert!(!expired.exists() && keep.exists() && unrelated.exists());
        Ok(())
    }
    #[test]
    fn rotation_expires_only_dated_regular_logs() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let logs = Logs::new(tmp.path());
        directory(&logs.dir)?;
        let now = time::macros::datetime!(2026-09-08 23:59 UTC);
        let cases = [
            ("software-update-2026-09-01.log", false),
            ("software-update-history-2026-09-01.log", false),
            ("hygiene-2026-09-01.log", false),
            ("hygiene-history-2026-09-01.log", false),
            ("software-update-2026-09-01T23-59-59.999Z.log", false),
            ("software-update-2026-09-02.log", true),
            ("software-update-history-2026-09-02.log", true),
            ("software-update-2026-09-02T00-00-00.000Z.log", true),
            ("hygiene-2026-09-09.log", true),
            ("hygiene-2026-09-01TZ.log", true),
            ("hygiene-2026-09-01T00:00:00Z.log", true),
            ("hygiene-2026-09-01-copy.log", true),
            ("hygiene-2026-09-01.log.gz", true),
            ("hygiene-2026-09-0.log", true),
            ("hygiene-2026-09-0é.log", true),
            ("hygiene-2026.09.01.log", true),
            ("hygiene-2026_09_01.log", true),
            ("hygiene-history-history-2026-09-01.log", true),
            ("other-2026-09-01.log", true),
        ];
        for (name, _) in cases {
            fs::write(logs.dir.join(name), "log")?;
        }
        let folder = logs.dir.join("hygiene-2026-08-01.log");
        fs::create_dir(&folder)?;
        let link = logs.dir.join("hygiene-2026-08-02.log");
        let target = tmp.path().join("target");
        fs::write(&target, "keep")?;
        std::os::unix::fs::symlink(&target, &link)?;
        logs.rotate(now)?;
        for (name, kept) in cases {
            assert_eq!(logs.dir.join(name).try_exists()?, kept, "{name}");
        }
        assert!(folder.is_dir() && link.is_symlink());
        assert_eq!(fs::read_to_string(target)?, "keep");
        Ok(())
    }
    #[test]
    fn final_receipt_and_alert_agree_on_cleanup_and_timeout() -> io::Result<()> {
        for (status, survivors, expected) in [
            (0, None, 0),
            (0, Some(2), 1),
            (23, Some(2), 23),
            (124, Some(0), 124),
        ] {
            let tmp = tempfile::tempdir()?;
            let logs = Logs::new(tmp.path());
            let timed_out = status == 124;
            let out = supervisor::Outcome {
                status,
                reason: if timed_out {
                    supervisor::Completion::TimedOut
                } else {
                    supervisor::Completion::Exited
                },
                survivors,
                diagnostics: None,
            };
            let result = finish(&logs, json!({"state":"running"}), out, |out| {
                assert_eq!(out.status, expected);
                assert_eq!(out.survivors, survivors);
                "failed"
            });
            assert_eq!(result.err().map_or(0, |e| e.0), expected);
            let receipt: Value =
                serde_json::from_slice(&fs::read(logs.updates.join("software-update.json"))?)?;
            assert_eq!(receipt["exitCode"], expected);
            assert_eq!(receipt["alert"], "failed");
            assert_eq!(
                receipt.get("timedOut").and_then(Value::as_bool),
                timed_out.then_some(true)
            );
            assert_eq!(
                receipt.get("survivors").and_then(Value::as_u64),
                survivors.filter(|&n| n > 0).map(|n| n as u64)
            );
        }
        Ok(())
    }

    #[test]
    fn system_capabilities_distinguish_graphics_from_dark_wake() {
        assert_eq!(capabilities("   \"System Capabilities\" = 15\n"), Some(15));
        assert_eq!(capabilities("   \"System Capabilities\" = 9\n"), Some(9));
        assert_eq!(capabilities("unexpected layout"), None);
        assert_eq!(capabilities("\"System Capabilities\" = invalid"), None);
    }

    #[test]
    fn dark_wake_defers_only_the_current_slot() {
        for (states, seconds) in [(vec![1, 3], 60), (vec![9, 9, 15], 120)] {
            let mut probes = states.into_iter();
            let mut waited = Duration::ZERO;
            assert!(await_wake(
                || Some(probes.next().unwrap()),
                || Duration::ZERO,
                |d| waited += d
            ));
            assert_eq!(waited, Duration::from_secs(seconds));
            assert!(probes.next().is_none());
        }
        assert!(!await_wake(
            || Some(0),
            || Duration::from_secs(19800),
            |_| panic!()
        ));
        for elapsed in [Duration::ZERO, Duration::MAX] {
            assert!(await_wake(|| None, || elapsed, |_| panic!()));
        }
    }
}
