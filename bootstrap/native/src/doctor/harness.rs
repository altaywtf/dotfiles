use super::{
    Finding,
    Harness::{self, Claude, Codex},
    Reply, Runtime,
    Status::{self, Failed, NeedsLogin, Unknown},
    TIMEOUT, Value, executable, fs, json, label, row,
};
use crate::{
    catalog::{Server, Transport},
    ownership::Entry,
};
use std::{
    io::{self, Read, Seek, Write},
    path::Path,
    process::Stdio,
};
use wait_timeout::ChildExt;

const SYNC: &str = "mise run agents:sync";
const AUTH: &[&str] = &["auth", "status", "--json"];

fn text(result: &Reply) -> String {
    let input = format!("{}\n{}", result.stdout, result.stderr);
    let mut chars = input.chars();
    let mut plain = String::new();
    while let Some(c) = chars.next() {
        let control = match c {
            '\x1b' => chars.next(),
            '\u{9b}' => Some('['),
            _ => {
                plain.push(c);
                continue;
            }
        };
        match control {
            Some('[') => {
                chars.find(|c| ('@'..='~').contains(c));
            }
            Some(']') => {
                if chars.find(|c| matches!(c, '\x07' | '\x1b')) == Some('\x1b') {
                    chars.next();
                }
            }
            _ => {}
        }
    }
    plain
}

fn signed_out(rt: &Runtime, harness: Harness, check: &str, repair: &str) -> Finding {
    if harness != Codex && rt.remote_mac {
        row(
            harness,
            check,
            Unknown,
            "cannot verify over SSH; the login keychain may be unavailable",
        )
    } else {
        row(harness, check, NeedsLogin, "signed out").repair(repair)
    }
}

pub(super) fn accounts(rt: &Runtime, dirs: &[String], rows: &mut Vec<Finding>) {
    let Some(cli) = rt.find("claude") else { return };
    for dir in dirs.iter().filter(|s| *s != "~/.claude") {
        let check = format!("claude account {dir}");
        let reply = super::capture(rt.command(&cli, AUTH).env(
            "CLAUDE_CONFIG_DIR",
            rt.home.join(dir.trim_start_matches("~/")),
        ));
        let h = Harness::Opencode;
        rows.push(match json(&reply)["loggedIn"].as_bool() {
            Some(true) => row(h, &check, Status::Ok, "signed in"),
            Some(false) => signed_out(
                rt,
                h,
                &check,
                &format!("CLAUDE_CONFIG_DIR={dir} claude auth login"),
            ),
            None => row(h, &check, Unknown, "login status unavailable"),
        });
    }
}

fn login(rt: &Runtime, h: Harness, cli: &Path) -> Finding {
    let claude = h == Claude;
    let result = rt.probe(cli, if claude { AUTH } else { &["login", "status"] });
    let logged_in = if claude {
        json(&result)["loggedIn"].as_bool()
    } else {
        let output = text(&result);
        ["Logged in", "Not logged in"]
            .into_iter()
            .find(|prefix| {
                output.lines().any(|s| {
                    s.strip_prefix(prefix).is_some_and(|tail| {
                        !tail.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                    })
                })
            })
            .map(|prefix| prefix == "Logged in")
    };
    match logged_in {
        Some(false) => signed_out(
            rt,
            h,
            "login",
            if claude {
                "claude auth login"
            } else {
                "codex login"
            },
        ),
        Some(true) if result.code == Some(0) => row(h, "login", Status::Ok, "signed in"),
        _ => row(h, "login", Failed, "login status unavailable").repair(if claude {
            "claude auth status"
        } else {
            "codex login status"
        }),
    }
}

fn helper_failure(rt: &Runtime, name: &str, path: &Path) -> Option<Finding> {
    let problem =
        match path.metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => "is missing",
            Err(_) => {
                return Some(
                    row(Claude, name, Failed, "cannot inspect headers helper")
                        .repair("Check the helper path, symlinks and directory permissions"),
                );
            }
            Ok(m) if !m.is_file() => "is not a regular file",
            Ok(_) if !executable(path) => "is not executable",
            Ok(_) => {
                let config: Value = match fs::read(rt.claude_dir.join(".claude.json")) {
                Ok(data) => match serde_json::from_slice(&data) {
                    Ok(config) => config,
                    Err(_) => return Some(row(Claude, name, Failed, "invalid Claude configuration")
                        .repair("Check the JSON syntax in .claude.json")),
                },
                Err(e) if e.kind() == io::ErrorKind::NotFound => Value::Null,
                Err(_) => return Some(
                    row(Claude, name, Failed, "cannot read Claude configuration").repair(
                        "Check that .claude.json is a readable file in CLAUDE_CONFIG_DIR or HOME",
                    ),
                ),
            };
                let entry = &config["mcpServers"][name];
                return (entry["headersHelper"].as_str() != path.to_str()
                    || entry.get("oauth").is_some())
                .then(|| {
                    row(Claude, name, Failed, "headers helper is not configured").repair(SYNC)
                });
            }
        };
    let path = path.display();
    Some(
        row(
            Claude,
            name,
            Failed,
            format!("headers helper {path} {problem}"),
        )
        .repair(format!(
            "create an executable {path} that prints the headers as JSON"
        )),
    )
}

fn claude(rt: &Runtime, cli: &Path, server: &Server) -> Finding {
    let name = &server.name;
    let helper = match &server.transport {
        Transport::Http(remote) => remote.headers_helper.as_deref().map(|s| {
            s.strip_prefix("~/")
                .map(|p| rt.home.join(p.trim_start_matches('/')))
                .unwrap_or_else(|| s.into())
        }),
        _ => None,
    };
    if let Some(path) = &helper
        && let Some(failure) = helper_failure(rt, name, path)
    {
        return failure;
    }
    let result = rt.probe(cli, &["mcp", "get", name]);
    if result.code != Some(0) {
        return row(Claude, name, Failed, "MCP probe failed").repair(SYNC);
    }
    let output = text(&result);
    let line = output
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("Status:"))
        .unwrap_or_default();
    if line.contains("Connected") {
        return row(
            Claude,
            name,
            Status::Ok,
            if helper.is_some() {
                "connected via headers helper"
            } else {
                "connected"
            },
        );
    }
    let repair = helper.map_or_else(
        || format!("claude mcp login {name}"),
        |p| format!("check the headers {} prints", p.display()),
    );
    let finding = if line.to_ascii_lowercase().contains("auth") {
        row(Claude, name, NeedsLogin, "authentication required")
    } else {
        row(Claude, name, Unknown, "no recognized status")
    };
    finding.repair(repair)
}

fn initialize(rt: &Runtime, path: &Path) -> io::Result<bool> {
    let mut input = tempfile::tempfile()?;
    input.write_all(br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"doctor","version":"1"}}}
"#)?;
    input.rewind()?;
    let mut output = tempfile::tempfile()?;
    let mut child = rt
        .command(path, &["mcp"])
        .stdin(input)
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .spawn()?;
    match child.wait_timeout(TIMEOUT) {
        Ok(Some(status)) if status.success() => {}
        Ok(Some(_)) => return Ok(false),
        _ => {
            let _ = child.kill();
            child.wait()?;
            return Ok(false);
        }
    }
    output.rewind()?;
    let reply: Value = serde_json::from_reader(output.take(1024 * 1024))?;
    Ok(reply["jsonrpc"] == "2.0"
        && reply["id"] == 1
        && reply["result"]["serverInfo"]["name"] == "paper-desktop"
        && reply["result"]["capabilities"]["tools"].is_object())
}

fn codex(rt: &Runtime, server: &Server, entries: &[Value]) -> Finding {
    let name = &server.name;
    let Some(entry) = entries.iter().rev().find(|e| e["name"] == *name) else {
        return row(Codex, name, Failed, "not configured").repair(SYNC);
    };
    if let Transport::Paper(path) = &server.transport {
        let t = &entry["transport"];
        if entry["enabled"] != true
            || t["type"] != "stdio"
            || t["command"].as_str() != path.to_str()
            || t["args"] != serde_json::json!(["mcp"])
        {
            return row(
                Codex,
                name,
                Failed,
                "managed Paper relay missing or disabled",
            )
            .repair(SYNC);
        }
        if !initialize(rt, path).unwrap_or(false) {
            return row(Codex, name, Failed, "Paper relay did not initialize")
                .repair("open Paper Desktop and retry");
        }
        return row(Codex, name, Status::Ok, "Paper relay initialized");
    }
    let auth = entry["auth_status"]
        .as_str()
        .filter(|s| {
            matches!(
                *s,
                "o_auth" | "oauth" | "bearer_token" | "unsupported" | "not_logged_in"
            )
        })
        .unwrap_or("unknown");
    row(
        Codex,
        name,
        Unknown,
        format!("{auth}; session validity is only reported at startup"),
    )
}

pub(super) fn collect(rt: &Runtime, servers: &[Entry<Server>], rows: &mut Vec<Finding>) {
    for (h, binary) in [(Claude, "claude"), (Codex, "codex")] {
        let Some(cli) = rt.find(binary) else {
            rows.push(row(
                h,
                "installation",
                Unknown,
                format!("Skipping {}: '{binary}' is not installed", label(h)),
            ));
            continue;
        };
        rows.push(row(h, "installation", Status::Ok, "installed"));
        rows.push(login(rt, h, &cli));
        let mut selected = servers
            .iter()
            .filter(|e| e.harnesses.contains(&h))
            .map(|e| &e.item)
            .peekable();
        if h == Claude {
            for server in selected {
                rows.push(claude(rt, &cli, server));
            }
        } else if selected.peek().is_some() {
            let result = rt.probe(&cli, &["mcp", "list", "--json"]);
            let inventory = json(&result);
            let entries = inventory
                .as_array()
                .filter(|list| list.iter().all(|e| e["name"].is_string()));
            for server in selected {
                rows.push(match entries {
                    _ if result.code != Some(0) => {
                        row(h, &server.name, Failed, "MCP probe failed").repair(SYNC)
                    }
                    None => row(h, &server.name, Failed, "unparseable MCP list").repair(SYNC),
                    Some(list) => codex(rt, server, list),
                });
            }
        }
    }
}
