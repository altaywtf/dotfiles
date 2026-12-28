use super::{Finding, Harness::Opencode, Runtime, Status, executable, json, row};
use std::path::{Path, PathBuf};

fn installed(rt: &Runtime, cli: &Path) -> Option<String> {
    let reply = rt.probe(cli, &["--version"]);
    if reply.code != Some(0) {
        return None;
    }
    for word in reply.stdout.split_whitespace() {
        for (i, _) in word.match_indices(|c: char| c.is_ascii_digit()) {
            if i != 0 && word.as_bytes()[i - 1].is_ascii_digit() {
                continue;
            }
            let version = &word[i..];
            let digit = |c: char| c.is_ascii_digit();
            if let Some(minor) = version.trim_start_matches(digit).strip_prefix('.')
                && minor.starts_with(digit)
                && let Some(patch) = minor.trim_start_matches(digit).strip_prefix('.')
                && patch.starts_with(digit)
            {
                return Some(version.into());
            }
        }
    }
    None
}

fn variable<'a>(process: &'a str, name: &str) -> Option<&'a str> {
    let start = process.split_once(&format!(" {name}="))?.1;
    for (i, whitespace) in start.match_indices(char::is_whitespace) {
        let tail = &start[i + whitespace.len()..];
        if let Some((key, _)) = tail.split(char::is_whitespace).next()?.split_once('=')
            && key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Some(&start[..i]);
        }
    }
    Some(start.trim_end())
}

fn service_claude(rt: &Runtime, pid: u64) -> Option<PathBuf> {
    let process = rt
        .probe(
            &rt.find("ps")?,
            &["eww", "-o", "command=", "-p", &pid.to_string()],
        )
        .stdout;
    if let Some(path) = variable(&process, "OPENCODE_CLAUDE_PATH").filter(|s| !s.is_empty()) {
        return Some(path.into());
    }
    std::env::split_paths(variable(&process, "PATH")?)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("claude"))
        .find(|p| executable(p))
}

fn compare(check: &str, running: Option<&str>, installed: Option<String>, repair: &str) -> Finding {
    match (running, installed) {
        (Some(a), Some(b)) if a == b => {
            row(Opencode, check, Status::Ok, format!("service uses {a}"))
        }
        (Some(a), Some(b)) => row(
            Opencode,
            check,
            Status::Failed,
            format!("service uses {a}; {b} is installed"),
        )
        .repair(repair),
        _ => row(Opencode, check, Status::Unknown, "cannot compare versions"),
    }
}

pub(super) fn versions(rt: &Runtime, cli: &Path, devbox: bool, rows: &mut Vec<Finding>) {
    let restart = if devbox {
        "Restart the OpenCode service when idle (docs/agents.md#opencode)"
    } else {
        "Quit and reopen OpenCode when idle"
    };
    let info = json(&rt.probe(cli, &["api", "get", "/api/info"]));
    let pid = info["pid"]
        .as_u64()
        .filter(|p| *p > 0 && info["version"].is_string());
    rows.push(compare(
        "version",
        pid.and_then(|_| info["version"].as_str()),
        installed(rt, cli),
        restart,
    ));
    if let Some(claude) = rt.find("claude") {
        let running = pid
            .and_then(|p| service_claude(rt, p))
            .and_then(|p| installed(rt, &p));
        rows.push(compare(
            "claude version",
            running.as_deref(),
            installed(rt, &claude),
            restart,
        ));
    }
}

pub(super) fn stopped(rt: &Runtime, desktop: bool) -> Finding {
    let unit = "dotfiles-opencode.service";
    let installed = rt.find("systemctl").is_some_and(|manager| {
        let reply = rt.probe(
            &manager,
            &["--user", "show", "--property=LoadState", "--value", unit],
        );
        if reply.code == Some(0) {
            reply.stdout.trim() == "loaded"
        } else {
            rt.config.join("systemd/user").join(unit).exists()
        }
    });
    let repair = if installed {
        "systemctl --user start dotfiles-opencode.service"
    } else if desktop {
        "Open OpenCode"
    } else {
        "opencode service start"
    };
    row(Opencode, "server", Status::Failed, "service unavailable").repair(repair)
}
