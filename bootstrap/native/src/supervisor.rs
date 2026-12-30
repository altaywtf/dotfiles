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

fn snapshot(inventory: &impl Fn(Duration) -> io::Result<Vec<Process>>) -> io::Result<Vec<Process>> {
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
    fn stop(
        &mut self,
        grace: Duration,
        inventory: &impl Fn(Duration) -> io::Result<Vec<Process>>,
    ) -> io::Result<usize> {
        let term = Instant::now() + grace;
        let mut sent = HashSet::new();
        let mut kill_deadline = None;
        loop {
            let remaining = self.members(snapshot(inventory)?);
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

fn stacks(
    rows: &[Process],
    capture: impl Fn(&mut Command) -> io::Result<crate::clients::Reply>,
) -> Vec<serde_json::Value> {
    let sample = |p: &Process| {
        let mut command = Command::new("/usr/bin/sample");
        command.args([&p.pid.to_string(), "1", "1", "-file", "/dev/stdout"]);
        let reply = capture(&mut command).ok()?;
        if reply.code != Some(0) {
            return None;
        }
        let (graph, _) = reply.stdout.split_once("Binary Images:")?;
        let graph = graph.get(graph.find("Call graph:")?..)?;
        let text = graph.chars().take(65536).collect::<String>();
        Some(serde_json::json!({"pid":p.pid,"callGraph":text}))
    };
    rows.iter().rev().take(3).filter_map(sample).collect()
}

fn diagnostic(timeout: Duration, rows: &[Process], sample_limit: Duration) -> io::Result<Vec<u8>> {
    let stacks = if cfg!(target_os = "macos") {
        stacks(rows, |cmd| capture_for(cmd, "sample", sample_limit))
    } else {
        vec![]
    };
    report(timeout, rows, stacks)
}

fn report(
    timeout: Duration,
    rows: &[Process],
    stacks: Vec<serde_json::Value>,
) -> io::Result<Vec<u8>> {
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
    supervise(command, dir, timeout, grace, inventory)
}

fn supervise(
    command: &mut Command,
    dir: &Path,
    timeout: Duration,
    grace: Duration,
    inventory: impl Fn(Duration) -> io::Result<Vec<Process>>,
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
            snapshot(&inventory).ok().and_then(|rows| {
                diagnostic(timeout, &family.members(rows), Duration::from_secs(2)).ok()
            })
        } else {
            None
        };
        let survivors = family
            .stop(grace, &inventory)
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
    fn missing_or_timed_out_inventory_never_claims_cleanup() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("diagnostics");
        let result = supervise(
            Command::new("/bin/sh")
                .current_dir(tmp.path())
                .args(["-c", "trap '' TERM; sleep 10 & echo $! > worker; wait"]),
            &dir,
            Duration::from_millis(400),
            Duration::ZERO,
            |_| parse("invalid\n"),
        )?;
        assert_eq!((result.status, result.reason), (124, Completion::TimedOut));
        assert_eq!(result.survivors, None);
        assert!(result.diagnostics.is_none() && !dir.exists());
        let pid = fs::read_to_string(tmp.path().join("worker"))?;
        let start = Instant::now();
        loop {
            let reply = Command::new("/bin/ps")
                .args(["-p", pid.trim(), "-o", "stat="])
                .output()?;
            let state = String::from_utf8_lossy(&reply.stdout);
            if state.trim().is_empty() || state.trim().starts_with('Z') {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(2), "worker survived");
            sleep(Duration::from_millis(10));
        }
        let calls = std::cell::Cell::new(0);
        let out = supervise(
            &mut Command::new("/usr/bin/true"),
            &dir,
            Duration::from_secs(5),
            Duration::ZERO,
            |_| {
                calls.set(calls.get() + 1);
                Err(io::ErrorKind::TimedOut.into())
            },
        )?;
        assert_eq!(out.status, 0);
        assert_eq!(out.survivors, None);
        assert!((3..=8).contains(&calls.get()));
        Ok(())
    }

    #[test]
    fn transient_inventory_error_retries_and_accepts_negative_uid() -> io::Result<()> {
        let attempts = std::cell::Cell::new(0);
        let rows = snapshot(&|_| {
            attempts.set(attempts.get() + 1);
            if attempts.get() == 1 {
                parse("truncated")
            } else {
                parse("999999 1 999999 -2 Sun Sep 20 10:53:05 2026 S 0.0\n")
            }
        })?;
        assert_eq!(attempts.get(), 2);
        assert_eq!(rows[0].uid, -2);
        Ok(())
    }

    #[test]
    fn samples_include_only_complete_successful_call_graphs() -> io::Result<()> {
        let rows = parse("42 1 42 501 Mon Feb  1 01:02:03 2025 S 0.1\n")?;
        let graph = "Call graph:\n    1 Thread_1\n\n";
        for (code, complete) in [(0, true), (124, true), (0, false)] {
            let samples = stacks(&rows, |cmd| {
                assert_eq!(cmd.get_program(), "/usr/bin/sample");
                assert!(cmd.get_args().eq(["42", "1", "1", "-file", "/dev/stdout"]));
                let suffix = if complete {
                    "Binary Images:\nprivate"
                } else {
                    ""
                };
                Ok(crate::clients::Reply {
                    code: Some(code),
                    stdout: format!("private\n{graph}{suffix}"),
                    stderr: String::new(),
                })
            });
            let diagnostic: serde_json::Value =
                serde_json::from_slice(&report(Duration::from_secs(1), &rows, samples)?)?;
            assert_eq!(diagnostic["processes"][0]["pid"], 42);
            let expected = if complete && code == 0 {
                serde_json::json!([{"pid":42,"callGraph":graph}])
            } else {
                serde_json::json!([])
            };
            assert_eq!(diagnostic["stacks"], expected);
        }
        let timed = stacks(&rows, |_| Err(io::ErrorKind::TimedOut.into()));
        let partial: serde_json::Value =
            serde_json::from_slice(&report(Duration::from_millis(100), &rows, timed)?)?;
        assert_eq!(partial["processes"][0]["pid"], 42);
        assert_eq!(partial["stacks"], serde_json::json!([]));
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn sample_timeout_preserves_inventory_and_real_sample_format() -> io::Result<()> {
        let pid = std::process::id();
        let rows = parse(&format!(
            "{pid} 1 {pid} 501 Mon Feb  1 01:02:03 2025 S 0.1\n"
        ))?;
        let capture = |limit| -> io::Result<serde_json::Value> {
            let bytes = diagnostic(Duration::from_millis(100), &rows, limit)?;
            Ok(serde_json::from_slice(&bytes)?)
        };
        let partial = capture(Duration::from_millis(100))?;
        assert_eq!(partial["processes"][0]["pid"], pid);
        assert_eq!(partial["stacks"], serde_json::json!([]));
        // Symbolicating the test runner can exceed the updater's two-second
        // budget. Give the format check its own deadline.
        let report = capture(Duration::from_secs(15))?;
        assert_eq!(report["processes"][0]["pid"], pid);
        assert_eq!(
            report["stacks"][0]["pid"], pid,
            "missing sample for this process"
        );
        assert!(
            report["stacks"][0]["callGraph"]
                .as_str()
                .expect("sample did not contain a call graph")
                .starts_with("Call graph:")
        );
        Ok(())
    }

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
