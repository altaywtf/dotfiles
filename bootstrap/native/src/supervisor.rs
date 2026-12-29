use crate::{checked, clients::capture_for, transaction::store};
use rustix::process::{Pid, Signal, getuid, kill_process, kill_process_group};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs,
    io::{self, Error},
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt},
        process::{CommandExt, ExitStatusExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::sleep,
    time::{Duration, Instant},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use wait_timeout::ChildExt;

#[derive(Serialize)]
struct Process {
    pid: i32,
    ppid: i32,
    pgid: i32,
    uid: i64,
    started: String,
    state: String,
    cpu: String,
}

fn parse(text: &str) -> io::Result<Vec<Process>> {
    let invalid = || Error::other("Invalid process list");
    if text.is_empty() || !text.ends_with('\n') {
        return Err(invalid());
    }
    text.lines()
        .map(|line| {
            let parts: Vec<_> = line.split_whitespace().collect();
            let [
                pid,
                ppid,
                pgid,
                uid,
                day,
                month,
                date,
                clock,
                year,
                state,
                cpu,
            ] = parts[..]
            else {
                return Err(invalid());
            };
            let pid = pid.parse().map_err(|_| invalid())?;
            if pid < 0 || clock.len() != 8 || year.len() != 4 {
                return Err(invalid());
            }
            Ok(Process {
                pid,
                ppid: ppid.parse().map_err(|_| invalid())?,
                pgid: pgid.parse().map_err(|_| invalid())?,
                uid: uid.parse().map_err(|_| invalid())?,
                started: [day, month, date, clock, year].join(" "),
                state: state.into(),
                cpu: cpu.into(),
            })
        })
        .collect()
}

fn inventory(limit: Duration) -> io::Result<Vec<Process>> {
    let reply = capture_for(
        Command::new("/bin/ps")
            .args(["-axo", "pid=,ppid=,pgid=,uid=,lstart=,stat=,pcpu="])
            .env("LC_ALL", "C"),
        "ps",
        limit,
    )?;
    if reply.code != Some(0) {
        return Err(Error::other("Process listing failed"));
    }
    parse(&reply.stdout)
}

fn snapshot() -> io::Result<Vec<Process>> {
    let read = || inventory(Duration::from_secs(2));
    for _ in 0..2 {
        if let Ok(rows) = read() {
            return Ok(rows);
        }
        sleep(Duration::from_millis(50));
    }
    read()
}

struct Family {
    group: Pid,
    known: HashSet<(i32, String)>,
}
impl Family {
    fn members(&mut self, rows: Vec<Process>) -> Vec<Process> {
        let mut selected: HashSet<_> = rows
            .iter()
            .filter(|p| {
                p.pgid == self.group.as_raw_pid()
                    || self.known.contains(&(p.pid, p.started.clone()))
            })
            .map(|p| p.pid)
            .collect();
        loop {
            let count = selected.len();
            for p in &rows {
                if selected.contains(&p.ppid) {
                    selected.insert(p.pid);
                }
            }
            if selected.len() == count {
                break;
            }
        }
        let found: Vec<_> = rows
            .into_iter()
            .filter(|p| {
                p.pid > 1
                    && selected.contains(&p.pid)
                    && p.uid == i64::from(getuid().as_raw())
                    && !p.state.starts_with('Z')
            })
            .collect();
        self.known
            .extend(found.iter().map(|p| (p.pid, p.started.clone())));
        found
    }
    fn stop(&mut self, grace: Duration) -> io::Result<usize> {
        let term = Instant::now() + grace;
        let mut sent = HashSet::new();
        let mut kill_deadline = None;
        loop {
            let remaining = self.members(snapshot()?);
            if remaining.is_empty() {
                return Ok(0);
            }
            let force = Instant::now() >= term;
            if force {
                let end =
                    kill_deadline.get_or_insert_with(|| Instant::now() + Duration::from_secs(1));
                if Instant::now() >= *end {
                    return Ok(remaining.len());
                }
            }
            for row in remaining {
                if (force || sent.insert((row.pid, row.started)))
                    && let Some(pid) = Pid::from_raw(row.pid)
                {
                    let _ = kill_process(pid, if force { Signal::KILL } else { Signal::TERM });
                }
            }
            sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(target_os = "macos")]
fn stacks(rows: &[Process]) -> Vec<serde_json::Value> {
    let sample = |p: &Process| {
        let mut command = Command::new("/usr/bin/sample");
        command.args([&p.pid.to_string(), "1", "1", "-file", "/dev/stdout"]);
        let reply = capture_for(&mut command, "sample", Duration::from_secs(2)).ok()?;
        let graph = reply.stdout.split("Binary Images:").next()?;
        let graph = graph.get(graph.find("Call graph:")?..)?;
        let text = graph.chars().take(65536).collect::<String>();
        Some(serde_json::json!({"pid":p.pid,"callGraph":text}))
    };
    rows.iter().rev().take(3).filter_map(sample).collect()
}

fn diagnostic(timeout: Duration, rows: &[Process]) -> io::Result<Vec<u8>> {
    #[cfg(target_os = "macos")]
    let stacks = stacks(rows);
    #[cfg(not(target_os = "macos"))]
    let stacks: Vec<serde_json::Value> = vec![];
    let time = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(Error::other)?;
    let record = serde_json::json!({"version":1,"capturedAt":time,"timeoutMs":timeout.as_millis(),"processes":&rows[..rows.len().min(256)],"stacks":stacks});
    Ok(serde_json::to_vec(&record)?)
}

fn save(dir: &Path, record: &[u8]) -> io::Result<PathBuf> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    if !checked(dir, true)? || dir.metadata()?.permissions().mode() & 0o077 != 0 {
        return Err(Error::other("Unsafe diagnostic directory"));
    }
    let name = "software-update-timeout.json";
    store(dir, name, record)?;
    Ok(dir.join(name))
}

#[derive(Debug)]
pub struct Outcome {
    pub status: u8,
    pub reason: Completion,
    pub survivors: Option<usize>,
    pub diagnostics: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Completion {
    Exited,
    TimedOut,
    Cancelled,
}

pub(crate) fn with_cancellation<T>(
    operation: impl FnOnce(&AtomicUsize) -> io::Result<T>,
) -> io::Result<(T, usize)> {
    static IDLE: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
    let mut guard = IDLE
        .lock()
        .map_err(|_| Error::other("Supervisor interrupted"))?;
    let signals = [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM];
    if guard.is_none() {
        let idle = Arc::new(AtomicBool::new(true));
        for signal in signals {
            signal_hook::flag::register_conditional_default(signal, idle.clone())?;
        }
        *guard = Some(idle);
    }
    let idle = guard.as_ref().expect("registered default handlers");
    let cancelled = Arc::new(AtomicUsize::new(0));
    let mut handlers = Vec::new();
    let result = (|| {
        for signal in signals {
            handlers.push(signal_hook::flag::register_usize(
                signal,
                cancelled.clone(),
                signal as usize,
            )?);
        }
        idle.store(false, Ordering::SeqCst);
        operation(&cancelled)
    })();
    idle.store(true, Ordering::SeqCst);
    for id in handlers {
        signal_hook::low_level::unregister(id);
    }
    result.map(|value| (value, cancelled.load(Ordering::SeqCst)))
}

pub fn run(
    command: &mut Command,
    dir: &Path,
    timeout: Duration,
    grace: Duration,
) -> io::Result<Outcome> {
    with_cancellation(|cancelled| {
        let mut child = command.stdin(Stdio::null()).process_group(0).spawn()?;
        let group = Pid::from_raw(child.id() as i32)
            .ok_or_else(|| Error::other("Invalid process group"))?;
        let mut family = Family {
            group,
            known: HashSet::new(),
        };
        let deadline = Instant::now() + timeout;
        let mut next_inventory = Instant::now();
        let result = loop {
            if cancelled.load(Ordering::Relaxed) != 0 {
                break Ok((130, Completion::Cancelled));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let tick = Duration::from_millis(100);
            let status = if remaining.is_zero() {
                child.try_wait()
            } else {
                child.wait_timeout(remaining.min(tick))
            };
            match status {
                Ok(None) if remaining.is_zero() => break Ok((124, Completion::TimedOut)),
                Ok(None) => {
                    if Instant::now() >= next_inventory
                        && deadline.saturating_duration_since(Instant::now()) > tick
                        && cancelled.load(Ordering::Relaxed) == 0
                    {
                        if let Ok(rows) = inventory(tick) {
                            family.members(rows);
                        }
                        next_inventory = Instant::now() + Duration::from_secs(1);
                    }
                }
                Ok(Some(status)) => {
                    break Ok((
                        status
                            .code()
                            .or_else(|| status.signal().map(|sig| 128 + sig))
                            .unwrap_or(1) as u8,
                        Completion::Exited,
                    ));
                }
                Err(e) => break Err(e),
            }
        };
        let report = if matches!(result, Ok((_, Completion::TimedOut))) {
            snapshot()
                .ok()
                .and_then(|rows| diagnostic(timeout, &family.members(rows)).ok())
        } else {
            None
        };
        let survivors = family
            .stop(grace)
            .map_err(|_| {
                let _ = kill_process_group(group, Signal::KILL);
            })
            .ok();
        if child.try_wait()?.is_none() {
            let _ = child.kill();
            child.wait_timeout(Duration::from_secs(1))?;
        }
        let (status, reason) = result?;
        let diagnostics = report.and_then(|bytes| save(dir, &bytes).ok());
        Ok(Outcome {
            status,
            reason,
            survivors,
            diagnostics,
        })
    })
    .map(|(outcome, _)| outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventories_reject_partial_rows_and_distinguish_reused_pids() {
        let row = |pid, parent, group, uid, year| {
            format!("{pid} {parent} {group} {uid} Mon Feb  1 01:02:03 {year} S 0.1\n")
        };
        let uid = getuid().as_raw() as i64;
        let mut family = Family {
            group: Pid::from_raw(42).unwrap(),
            known: HashSet::new(),
        };
        let list =
            row(42, 1, 42, uid, 2025) + &row(43, 42, 43, uid, 2025) + &row(44, 42, 42, -1, 2025);
        assert!(parse(list.trim_end()).is_err());
        assert!(parse("12 34 56\n").is_err());
        assert_eq!(family.members(parse(&list).unwrap()).len(), 2);
        assert_eq!(
            family
                .members(parse(&row(43, 1, 43, uid, 2025)).unwrap())
                .len(),
            1
        );
        assert!(
            family
                .members(parse(&row(43, 1, 43, uid, 2026)).unwrap())
                .is_empty()
        );
    }
}
