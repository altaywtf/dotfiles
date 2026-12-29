use super::*;
use crate::catalog::{Category, Server, Transport};
use crate::ownership::{
    Entry,
    journal::Presence,
    ledger::{Ledger, Mcp},
};
use serde_json::{Value, json};
use std::io::Write;
use std::{env, fs, path::Path};
use url::Url;
use wait_timeout::ChildExt;

fn claude_entry(home: &Path, name: &str) -> io::Result<Option<Value>> {
    let path = env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.into())
        .join(".claude.json");
    let Some(text) = contents(path)? else {
        return Ok(None);
    };
    let doc: Value =
        serde_json::from_str(&text).map_err(|_| Error::other("Invalid Claude configuration"))?;
    Ok(doc["mcpServers"].get(name).cloned())
}

fn helper(home: &Path, value: &str) -> io::Result<String> {
    let Some(relative) = value.strip_prefix("~/") else {
        return Ok(value.into());
    };
    home.join(relative.trim_start_matches('/'))
        .into_os_string()
        .into_string()
        .map_err(|_| Error::other("Invalid helper path"))
}

fn contents(path: PathBuf) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn matches(home: &Path, h: Harness, server: &Server, reply: &Reply) -> io::Result<bool> {
    if reply.code != Some(0) {
        return Ok(false);
    }
    let claude = h == Harness::Claude;
    let line = |field: &str, value: &str| {
        reply
            .stdout
            .lines()
            .any(|s| s.trim() == format!("{field}: {value}"))
    };
    let (headers, oauth) = match &server.transport {
        Transport::Paper(path) => {
            if !line(
                if claude { "Command" } else { "command" },
                &path.to_string_lossy(),
            ) || !line(if claude { "Args" } else { "args" }, "mcp")
            {
                return Ok(false);
            }
            (None, None)
        }
        Transport::Http(remote) => {
            if !line(if claude { "URL" } else { "url" }, &remote.url) {
                return Ok(false);
            }
            (
                remote
                    .headers_helper
                    .as_deref()
                    .map(|s| helper(home, s))
                    .transpose()?,
                remote.oauth.as_ref(),
            )
        }
    };
    let config = |key: &str, default: PathBuf| {
        env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or(default)
    };
    if claude {
        let entry = claude_entry(home, &server.name)?.unwrap_or_default();
        return Ok(
            entry.get("headersHelper").and_then(Value::as_str) == headers.as_deref()
                && entry.get("oauth")
                    == oauth
                        .map(|o| json!({"clientId":o.client_id,"callbackPort":o.callback_port}))
                        .as_ref(),
        );
    }
    let path = config("CODEX_HOME", home.join(".codex")).join("config.toml");
    let doc: toml::Value = toml::from_str(&contents(path)?.unwrap_or_default())
        .map_err(|_| Error::other("Invalid Codex config"))?;
    let saved = doc
        .get("mcp_servers")
        .and_then(|m| m.get(&server.name))
        .and_then(|m| m.get("oauth"));
    let client = saved.and_then(|o| o.get("client_id"));
    let Some(o) = oauth else {
        return Ok(client.is_none() && saved.and_then(|o| o.get("callback_url")).is_none());
    };
    let callback = saved
        .and_then(|o| o.get("callback_url"))
        .and_then(toml::Value::as_str)
        .and_then(|s| Url::parse(s).ok());
    Ok(client.and_then(toml::Value::as_str) == Some(&o.client_id)
        && callback.is_some_and(|url| {
            url.scheme() == "http"
                && url.host_str() == Some("localhost")
                && url.port() == Some(o.callback_port)
        }))
}

fn presence(reply: &Reply, name: &str) -> Presence {
    let error = reply.stderr.trim();
    if reply.code == Some(0) {
        Presence::Present
    } else if reply.code == Some(1)
        && (error.starts_with(&format!("No MCP server named \"{name}\"."))
            || error == format!("Error: No MCP server named '{name}' found."))
    {
        Presence::Absent
    } else {
        Presence::Unknown
    }
}

impl Clients {
    fn lookup_server(&self, h: Harness, name: &str) -> io::Result<Option<Reply>> {
        let reply = self.run(h, &["mcp", "get", name])?;
        match presence(&reply, name) {
            Presence::Present => Ok(Some(reply)),
            Presence::Absent => Ok(None),
            Presence::Unknown => Err(Error::other(format!(
                "{h:?} could not verify MCP server {name}; leaving it unchanged"
            ))),
        }
    }

    fn restore_claude(&self, name: &str, previous: Value) -> io::Result<()> {
        let binary = self
            .claude
            .as_ref()
            .ok_or_else(|| Error::other("Missing Claude"))?;
        let mut child = Command::new(binary)
            .args(["mcp", "add-json", "-s", "user", name, "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::other("Missing Claude input"))?;
        let writer = std::thread::spawn(move || stdin.write_all(previous.to_string().as_bytes()));
        match child.wait_timeout(Duration::from_secs(120)) {
            Ok(Some(status)) if status.success() => writer
                .join()
                .map_err(|_| Error::other("Claude input failed"))?,
            result => {
                let _ = child.kill();
                child.wait()?;
                result?;
                Err(Error::other("Claude could not restore the previous server"))
            }
        }
    }
    fn remove_server(&self, h: Harness, name: &str) -> io::Result<()> {
        let reply = if h == Harness::Claude {
            self.run(h, &["mcp", "remove", "-s", "user", name])?
        } else {
            self.run(h, &["mcp", "remove", name])?
        };
        if reply.code != Some(0) {
            return Err(reply.failure(&format!("{h:?}: mcp remove {name}")));
        }
        Ok(())
    }

    fn add_server(&self, h: Harness, home: &Path, server: &Server) -> io::Result<Reply> {
        let name = &server.name;
        let run = |args: &[&str]| self.run(h, args);
        match &server.transport {
            Transport::Paper(path) => {
                let binary = path
                    .to_str()
                    .ok_or_else(|| Error::other("Invalid Paper path"))?;
                if h == Harness::Claude {
                    run(&["mcp", "add", "-s", "user", name, "--", binary, "mcp"])
                } else {
                    run(&["mcp", "add", name, "--", binary, "mcp"])
                }
            }
            Transport::Http(remote) if h == Harness::Claude => {
                if remote.headers_helper.is_none() && remote.oauth.is_none() {
                    return run(&["mcp", "add", "-t", "http", "-s", "user", name, &remote.url]);
                }
                let mut config = json!({"type":"http","url":remote.url});
                if let Some(value) = &remote.headers_helper {
                    config["headersHelper"] = Value::String(helper(home, value)?);
                }
                if let Some(o) = &remote.oauth {
                    config["oauth"] =
                        json!({"clientId":o.client_id,"callbackPort":o.callback_port});
                }
                run(&["mcp", "add-json", "-s", "user", name, &config.to_string()])
            }
            Transport::Http(remote) => {
                if let Some(o) = &remote.oauth {
                    let setting = format!(
                        "mcp_oauth_callback_url=\"http://localhost:{}/callback\"",
                        o.callback_port
                    );
                    run(&[
                        "mcp",
                        "add",
                        "-c",
                        &setting,
                        name,
                        "--url",
                        &remote.url,
                        "--oauth-client-id",
                        &o.client_id,
                    ])
                } else {
                    run(&["mcp", "add", name, "--url", &remote.url])
                }
            }
        }
    }

    fn ensure_server(
        &self,
        home: &Path,
        h: Harness,
        server: &Server,
        ledger: &mut Ledger<Mcp>,
    ) -> io::Result<()> {
        let name = &server.name;
        let before = if let Some(existing) = self.lookup_server(h, name)? {
            if matches(home, h, server, &existing)? {
                println!("{h:?}: {name} is already configured");
                return Ok(());
            }
            Presence::Present
        } else {
            Presence::Absent
        };
        ledger.install(Mcp { name: name.clone() }, h, before, || {
            if before == Presence::Present && h == Harness::Claude {
                let previous = claude_entry(home, name)?
                    .filter(Value::is_object)
                    .ok_or_else(|| {
                        Error::other(
                            "Cannot safely replace a Claude server without its user configuration",
                        )
                    })?;
                self.remove_server(h, name)?;
                let failure = match self.add_server(h, home, server) {
                    Ok(reply) if reply.code == Some(0) => return Ok(()),
                    Ok(reply) => reply.failure(&format!("Claude: mcp replace {name}")),
                    Err(e) => e,
                };
                if claude_entry(home, name)?.is_none() {
                    self.restore_claude(name, previous)
                        .map_err(|e| Error::other(format!("{failure}; {e}")))?;
                }
                return Err(failure);
            }
            let added = self.add_server(h, home, server)?;
            if added.code == Some(0) {
                return Ok(());
            }
            if h == Harness::Codex
                && let Some(saved) = self.lookup_server(h, name)?
                && matches(home, h, server, &saved)?
            {
                eprintln!("Configured {name}; if login is required, run codex mcp login {name}");
                return Ok(());
            }
            Err(added.failure(&format!("{h:?}: mcp add {name}")))
        })
    }

    pub fn mcps(
        &self,
        home: &Path,
        dir: &Path,
        repo: &Path,
        category: &Category<Server>,
    ) -> io::Result<()> {
        let selected: Vec<_> = category
            .entries
            .iter()
            .map(|e| Entry {
                item: Mcp {
                    name: e.item.name.clone(),
                },
                harnesses: e.harnesses.clone(),
            })
            .collect();
        let available = self.available();
        let ledger = Ledger::open(dir, repo, &selected, &category.overlay, &available)?;
        ledger.reconcile(
            |ledger| {
                let mut failures = Vec::new();
                for h in available {
                    for entry in &category.entries {
                        if entry.harnesses.contains(&h)
                            && let Err(e) = self.ensure_server(home, h, &entry.item, ledger)
                        {
                            failures.push(e.to_string());
                        }
                    }
                }
                if failures.is_empty() {
                    Ok(())
                } else {
                    Err(Error::other(failures.join("\n")))
                }
            },
            |item, h| {
                // A failed cleanup leaves the old lock, including successful removals.
                if self.lookup_server(h, &item.name)?.is_some() {
                    self.remove_server(h, &item.name)?;
                }
                Ok(())
            },
        )
    }
}
