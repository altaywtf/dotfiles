use super::{JOB, Logs};
use crate::{
    checked,
    supervisor::{Completion, Outcome},
    transaction::store,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Error, Read, Seek, SeekFrom, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};
use wait_timeout::ChildExt;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Destination {
    bot_token: String,
    chat_id: String,
}
pub(super) fn config(home: &Path) -> io::Result<Option<Destination>> {
    let path = home.join(".config/dotfiles/update-alerts.json");
    if !checked(&path, false)? {
        return Ok(None);
    }
    let invalid = || Error::other("Invalid update alert configuration");
    let info = path.metadata()?;
    if info.permissions().mode() & 0o077 != 0 || info.len() > 8192 {
        return Err(invalid());
    }
    let dest: Destination = serde_json::from_slice(&fs::read(path)?).map_err(|_| invalid())?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (id, key) = dest.bot_token.split_once(':').ok_or_else(invalid)?;
    if !digits(id)
        || key.is_empty()
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || !digits(dest.chat_id.strip_prefix('-').unwrap_or(&dest.chat_id))
    {
        return Err(invalid());
    }
    Ok(Some(dest))
}

fn log_tail(path: &Path) -> io::Result<String> {
    if !checked(path, false)? {
        return Err(Error::other("Log unavailable"));
    }
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(1_048_576)))?;
    let mut bytes = vec![];
    file.take(1_048_576).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn failures(log: &str) -> Vec<String> {
    let mut steps = Vec::new();
    let mut checks = Vec::new();
    let mut summary = false;
    for line in log.lines().map(str::trim) {
        if line.starts_with("―― ") && line.ends_with(" - Summary ――") {
            summary = true;
            steps.clear();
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
            let item = format!("- {}", check.chars().take(200).collect::<String>());
            if !checks.contains(&item) {
                checks.push(item);
            }
        }
    }
    if !steps.is_empty() {
        checks.insert(0, format!("failed steps: {}", steps.join(", ")));
    }
    checks
}

fn label(command: &mut Command) -> io::Result<String> {
    let reply = crate::clients::capture_for(
        command,
        "account identity",
        std::time::Duration::from_secs(2),
    )?;
    if reply.code != Some(0) {
        return Err(Error::other("Missing account identity"));
    }
    Ok(reply.stdout.trim().into())
}

fn body(dest: &Destination, logs: &Logs, out: &Outcome) -> io::Result<Value> {
    let failing = out.status != 0;
    let icon = if failing { "🔴" } else { "✅" };
    let host = label(&mut Command::new("/bin/hostname"))?;
    let title = format!(
        "{host}: {JOB} {}",
        if failing { "failed" } else { "recovered" }
    );
    let mut lines = vec![format!("{icon} {title}")];
    if failing {
        let path = logs.dir.join("software-update.log");
        let log = log_tail(&path);
        if log.is_ok() {
            lines.push(format!("log: {}", path.display()));
        } else if cfg!(target_os = "linux") {
            lines.push("log: journalctl --user -u dotfiles-software-update".into());
        }
        let user = label(Command::new("/usr/bin/id").arg("-un"))?;
        lines.push(format!(
            "user {user} · exit code {}{}",
            out.status,
            if out.reason == Completion::TimedOut {
                " · timed out"
            } else {
                ""
            }
        ));
        lines.extend(failures(&log.unwrap_or_default()));
        if let Some(n) = out.survivors
            && n > 0
        {
            lines.push(format!("processes still running: {n}"));
        }
        if let Some(path) = &out.diagnostics {
            lines.push(format!("diagnostics: {}", path.display()));
        }
    }
    Ok(
        json!({"chat_id":dest.chat_id,"text":lines.join("\n").chars().take(4000).collect::<String>(),
        "entities":[{"type":"bold","offset":icon.encode_utf16().count()+1,"length":title.encode_utf16().count()}],
        "disable_notification":!failing,"link_preview_options":{"is_disabled":true}}),
    )
}

fn send(dest: &Destination, message: Value) -> io::Result<()> {
    send_with(Command::new("/usr/bin/curl"), dest, message)
}

fn send_with(cmd: Command, dest: &Destination, message: Value) -> io::Result<()> {
    let (reply, signal) = crate::supervisor::with_cancellation(|cancelled| {
        Ok(request(cmd, dest, message, cancelled))
    })?;
    if signal != 0 {
        signal_hook::low_level::emulate_default_handler(signal as i32)?;
        return Err(io::ErrorKind::Interrupted.into());
    }
    reply
}

fn request(
    mut cmd: Command,
    dest: &Destination,
    message: Value,
    cancelled: &AtomicUsize,
) -> io::Result<()> {
    let mut child = cmd
        .args([
            "-q",
            "--silent",
            "--fail",
            "--max-time",
            "10",
            "--max-filesize",
            "65536",
            "--write-out",
            "\\n%{http_code}",
            "--header",
            "Content-Type: application/json",
            "--config",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| Error::other("Missing curl input"))?;
    let written = writeln!(
        input,
        "url = \"https://api.telegram.org/bot{}/sendMessage\"\ndata = {}",
        dest.bot_token,
        json!(message.to_string())
    );
    drop(input);
    let output = child
        .stdout
        .take()
        .ok_or_else(|| Error::other("Missing curl output"))?;
    let response = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        output.take(65537).read_to_end(&mut bytes)?;
        Ok::<_, io::Error>(bytes)
    });
    let status = loop {
        if cancelled.load(Ordering::SeqCst) != 0 {
            let _ = child.kill();
            break child.wait()?;
        }
        if let Some(status) = child.wait_timeout(Duration::from_millis(50))? {
            break status;
        }
    };
    let reply = response
        .join()
        .map_err(|_| Error::other("Could not read curl response"))??;
    written?;
    if !status.success() || reply.len() > 65536 || !confirmed(&reply) {
        return Err(Error::other("Update alert was not confirmed"));
    }
    Ok(())
}

fn confirmed(reply: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(reply) else {
        return false;
    };
    let Some((body, status)) = text.rsplit_once('\n') else {
        return false;
    };
    status.parse::<u16>().is_ok_and(|s| (200..300).contains(&s))
        && serde_json::from_str::<Value>(body).is_ok_and(|v| v["ok"] == true)
}

fn transition(
    dest: &Destination,
    logs: &Logs,
    out: &Outcome,
    deliver: impl FnOnce(&Destination, Value) -> io::Result<()>,
) -> io::Result<&'static str> {
    if out.reason == Completion::Cancelled && out.survivors == Some(0) {
        return Ok("not-needed");
    }
    let name = "software-update-alert.json";
    let path = logs.updates.join(name);
    let failing = out.status != 0;
    let previous = checked(&path, false)?
        && fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .is_some_and(|v| v["failing"] == true);
    if previous == failing {
        return Ok("not-needed");
    }
    deliver(dest, body(dest, logs, out)?)?;
    store(
        &logs.updates,
        name,
        format!("{}\n", json!({"failing":failing})).as_bytes(),
    )?;
    Ok("sent")
}

pub(super) fn notify(
    destination: io::Result<Option<Destination>>,
    logs: &Logs,
    out: &Outcome,
) -> &'static str {
    match destination {
        Ok(Some(dest)) => transition(&dest, logs, out, send).unwrap_or_else(|_| {
            eprintln!("Update alert delivery failed; the update will not be repeated.");
            "failed"
        }),
        Ok(None) => "not-configured",
        Err(_) => {
            eprintln!("Invalid update alert configuration; continuing without alerts.");
            "failed"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    fn fixture() -> Destination {
        Destination {
            bot_token: "123:fixture".into(),
            chat_id: "-123".into(),
        }
    }

    #[test]
    fn request_keeps_destination_on_stdin_and_requires_confirmation() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dest = fixture();
        for (response, code, accepted) in [
            ("", 7, false),
            ("{}\n401", 0, false),
            ("{\"ok\":true}\n503", 0, false),
            ("<html>\n200", 0, false),
            ("{\"ok\":false}\n200", 0, false),
            ("{\"ok\":true}\n200", 0, true),
        ] {
            let mut cmd = Command::new("/bin/sh");
            cmd.current_dir(tmp.path())
                .env_clear()
                .env("RESPONSE", response)
                .env("CODE", code.to_string())
                .args([
                    "-c",
                    r#"echo "$*" > args
/bin/cat > input
printf '%s' "$RESPONSE"
exit "$CODE""#,
                    "stub",
                ]);
            let message = json!({"chat_id":dest.chat_id,"text":"fixture\nline"});
            let result = send_with(cmd, &dest, message.clone());
            assert_eq!(result.is_ok(), accepted);
            let args = fs::read_to_string(tmp.path().join("args"))?;
            assert!(!args.contains(&dest.bot_token));
            assert!(args.starts_with("-q ") && args.contains("--max-time 10"));
            assert!(!args.contains("--location") && !args.contains("--retry"));
            let input = fs::read_to_string(tmp.path().join("input"))?;
            let (url, data) = input.split_once('\n').unwrap();
            assert_eq!(
                url,
                format!(
                    "url = \"https://api.telegram.org/bot{}/sendMessage\"",
                    dest.bot_token
                )
            );
            let body: String = serde_json::from_str(data.strip_prefix("data = ").unwrap())?;
            assert_eq!(serde_json::from_str::<Value>(&body)?, message);
        }
        Ok(())
    }

    #[test]
    fn interrupted_alert_reaps_transport_before_exiting() -> io::Result<()> {
        use std::os::unix::process::ExitStatusExt;
        if std::env::var_os("ALERT_CANCELLATION_FIXTURE").is_some() {
            let logs = Logs::new(&std::env::current_dir()?);
            let record = json!({"state":"running"});
            logs.receipt(&record);
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", "echo $$ >> transport; /bin/cat > /dev/null; kill -TERM \"$PPID\"; exec /bin/sleep 5"]);
            let out = Outcome {
                status: 124,
                reason: Completion::TimedOut,
                survivors: Some(0),
                diagnostics: None,
            };
            let _ = super::super::finish(&logs, record, out, |out| {
                transition(&fixture(), &logs, out, |dest, body| {
                    send_with(cmd, dest, body)
                })
                .unwrap_or("failed")
            });
            panic!("expected termination");
        }
        let tmp = tempfile::tempdir()?;
        let started = std::time::Instant::now();
        let status = Command::new(std::env::current_exe()?)
            .current_dir(tmp.path())
            .env_clear()
            .env("ALERT_CANCELLATION_FIXTURE", "1")
            .args([
                "--exact",
                "updates::alerts::tests::interrupted_alert_reaps_transport_before_exiting",
            ])
            .status()?;
        assert_eq!(status.signal(), Some(signal_hook::consts::SIGTERM));
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "transport ran to completion"
        );
        let pid = fs::read_to_string(tmp.path().join("transport"))?;
        let child = rustix::process::Pid::from_raw(pid.trim().parse().unwrap()).unwrap();
        assert_eq!(
            rustix::process::test_kill_process(child),
            Err(rustix::io::Errno::SRCH)
        );
        let logs = Logs::new(tmp.path());
        let receipt: Value =
            serde_json::from_slice(&fs::read(logs.updates.join("software-update.json"))?)?;
        assert_eq!(receipt["state"], "running");
        assert!(!logs.updates.join("software-update-alert.json").exists());
        let out = Outcome {
            status: 124,
            reason: Completion::TimedOut,
            survivors: Some(0),
            diagnostics: None,
        };
        assert_eq!(transition(&fixture(), &logs, &out, |_, _| Ok(()))?, "sent");
        Ok(())
    }

    #[test]
    fn delivery_errors_leave_the_transition_pending_without_repeating_the_update() -> io::Result<()>
    {
        for response in [
            "",
            "{}\n401",
            "{\"ok\":true}\n503",
            "bad\n200",
            "{\"ok\":false}\n200",
        ] {
            let tmp = tempfile::tempdir()?;
            let logs = Logs::new(tmp.path());
            let settings = tmp.path().join(".config/dotfiles");
            fs::create_dir_all(&settings)?;
            let path = settings.join("update-alerts.json");
            let dest = fixture();
            fs::write(
                &path,
                json!({"botToken":dest.bot_token,"chatId":dest.chat_id}).to_string(),
            )?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
            assert!(config(tmp.path()).is_err());
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            let dest = config(tmp.path())?.unwrap();
            let mut messages = vec![];
            for (status, expected) in [
                (23, "failed"),
                (23, "sent"),
                (127, "not-needed"),
                (0, "sent"),
                (0, "not-needed"),
            ] {
                let record = json!({"state":"running","startedAt":"fixture"});
                logs.receipt(&record);
                let out = Outcome {
                    status,
                    reason: Completion::Exited,
                    survivors: Some(0),
                    diagnostics: None,
                };
                let result = super::super::finish(&logs, record, out, |out| {
                    transition(&dest, &logs, out, |_, message| {
                        messages.push(message);
                        if messages.len() == 1 && !confirmed(response.as_bytes()) {
                            return Err(Error::other("private diagnostic"));
                        }
                        Ok(())
                    })
                    .unwrap_or("failed")
                });
                assert_eq!(result.err().map_or(0, |e| e.0), status);
                let bytes = fs::read_to_string(logs.updates.join("software-update.json"))?;
                assert!(!bytes.contains("private diagnostic") && !bytes.contains(&dest.bot_token));
                let receipt: Value = serde_json::from_str(&bytes)?;
                assert_eq!(receipt["alert"], expected);
                assert_eq!(receipt["exitCode"], status);
                let history = fs::read_dir(&logs.dir)?
                    .map(|entry| fs::read_to_string(entry?.path()))
                    .collect::<io::Result<Vec<_>>>()?;
                assert!(
                    history
                        .iter()
                        .all(|s| !s.contains("private diagnostic") && !s.contains(&dest.bot_token))
                );
                assert!(history.iter().any(|s| s.ends_with(&bytes)));
            }
            assert_eq!(messages.len(), 3);
            for (i, body) in messages.iter().enumerate() {
                let entity = &body["entities"][0];
                assert_eq!(entity["type"], "bold");
                let title = body["text"]
                    .as_str()
                    .unwrap()
                    .encode_utf16()
                    .skip(entity["offset"].as_u64().unwrap() as usize)
                    .take(entity["length"].as_u64().unwrap() as usize)
                    .collect::<Vec<_>>();
                let title = String::from_utf16(&title).unwrap();
                assert!(title.ends_with(if i == 2 {
                    ": software-update recovered"
                } else {
                    ": software-update failed"
                }));
                assert_eq!(body["disable_notification"], i == 2);
            }
        }
        Ok(())
    }

    #[test]
    fn timeout_message_reports_only_failure_details() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let logs = Logs::new(tmp.path());
        fs::create_dir_all(&logs.dir)?;
        let log = logs.dir.join("software-update.log");
        fs::write(
            &log,
            "private diagnostic\n―― old - Summary ――\nstale: FAILED\n―― current - Summary ――\nHost hygiene: FAILED\nManaged dotfiles: FAILED\nhygiene warning: failed: cache cleanup\n",
        )?;
        let out = Outcome {
            status: 124,
            reason: Completion::TimedOut,
            survivors: Some(2),
            diagnostics: Some(logs.updates.join("timeout.json")),
        };
        let dest = fixture();
        let message = body(&dest, &logs, &out)?;
        let text = message["text"].as_str().unwrap();
        assert!(text.starts_with("🔴 ") && text.contains(": software-update failed\n"));
        assert!(text.contains(&format!("log: {}\n", log.display())));
        assert!(text.contains("exit code 124 · timed out\nfailed steps: Host hygiene, Managed dotfiles\n- cache cleanup\nprocesses still running: 2\ndiagnostics: "));
        assert!(
            !text.contains("private") && !text.contains("stale") && !text.contains(&dest.bot_token)
        );
        assert_eq!(message["entities"][0]["offset"], 3);
        assert_eq!(message["chat_id"], dest.chat_id);
        Ok(())
    }
    #[test]
    fn only_confirmed_transitions_advance_alert_state() -> io::Result<()> {
        assert!(confirmed(b"{\"ok\":true}\n200"));
        for response in ["{\"ok\":true}\n302", "{\"ok\":false}\n200", "invalid\n200"] {
            assert!(!confirmed(response.as_bytes()));
        }
        let tmp = tempfile::tempdir()?;
        let logs = Logs::new(tmp.path());
        fs::create_dir_all(&logs.updates)?;
        let dest = Destination {
            bot_token: String::new(),
            chat_id: "123".into(),
        };
        let mut out = Outcome {
            status: 0,
            reason: Completion::Exited,
            survivors: Some(0),
            diagnostics: None,
        };
        let sent = RefCell::new(Vec::new());
        let deliver = |_: &Destination, body: Value| {
            sent.borrow_mut().push(body);
            Ok(())
        };
        assert_eq!(transition(&dest, &logs, &out, deliver)?, "not-needed");
        out.status = 130;
        out.reason = Completion::Cancelled;
        assert_eq!(transition(&dest, &logs, &out, deliver)?, "not-needed");
        assert!(!logs.updates.join("software-update-alert.json").exists());
        out.reason = Completion::Exited;
        assert!(transition(&dest, &logs, &out, |_, _| Err(Error::other("rejected"))).is_err());
        assert_eq!(transition(&dest, &logs, &out, deliver)?, "sent");
        assert_eq!(transition(&dest, &logs, &out, deliver)?, "not-needed");
        out.status = 0;
        assert_eq!(transition(&dest, &logs, &out, deliver)?, "sent");
        let messages = sent.borrow();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["disable_notification"], false);
        assert_eq!(messages[1]["disable_notification"], true);
        assert_eq!(
            failures(
                "unrelated: FAILED\n―― daily - Summary ――\nfoo: FAILED\nfoo: FAILED\nhygiene warning: failed: bar"
            ),
            ["failed steps: foo", "- bar"]
        );
        Ok(())
    }
}
