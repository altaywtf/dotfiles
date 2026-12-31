use super::{
    Finding,
    Harness::Opencode,
    Runtime, Selection,
    Status::{self, Failed, NeedsLogin, Unknown},
    Value, fs, harness, json, row, service, skills,
};
use crate::{
    catalog::{Category, Plugin},
    clients::{Clients, PluginMode},
};
use serde::Deserialize;
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
};

fn desktop(rt: &Runtime) -> Option<PathBuf> {
    let cli = Path::new("/Applications/OpenCode.app/Contents/Resources/opencode-cli");
    if cfg!(test) || !cli.is_file() {
        return None;
    }
    let uid = rustix::process::getuid().as_raw().to_string();
    let user = rt.probe(
        Path::new("/usr/bin/dscacheutil"),
        &["-q", "user", "-a", "uid", &uid],
    );
    (user.code == Some(0)
        && user
            .stdout
            .lines()
            .filter_map(|l| l.strip_prefix("dir: "))
            .any(|dir| Path::new(dir) == rt.home))
    .then(|| cli.into())
}

#[derive(Default)]
struct Settings {
    managed: Vec<String>,
    skills: Vec<PathBuf>,
    accounts: Vec<String>,
    buffer: u64,
}

fn settings(
    rt: &Runtime,
    repo: &Path,
    profile: Selection,
    plugins: &Category<Plugin>,
) -> io::Result<Settings> {
    let dir = rt.config.join("opencode");
    let clients = Clients {
        claude: rt.find("claude"),
        codex: rt.find("codex"),
        opencode: true,
        grok: false,
    };
    let entries =
        clients.selected_rules(&rt.home.join(".local/state/dotfiles/agents"), repo, plugins)?;
    clients.opencode_config(rt.home, &dir, profile, &entries, PluginMode::Check)?;
    let file = dir.join("opencode.jsonc");
    crate::checked(&file, false)?;
    let text = fs::read_to_string(file)?;
    let invalid = || io::Error::other("Invalid OpenCode configuration");
    let doc: Value = serde_json::from_str(text.split_once('\n').ok_or_else(invalid)?.1)?;
    let servers = doc["mcp"]["servers"].as_object().ok_or_else(invalid)?;
    let mut managed: Vec<_> = servers.keys().cloned().collect();
    managed.sort_by_key(
        |name| match (name.as_str(), servers[name]["type"].as_str()) {
            ("paper", Some("local")) => 0,
            ("browse", Some("local")) => 2,
            _ => 1,
        },
    );
    let dirs = &doc["providers"]["claude-agent"]["settings"]["configDir"];
    Ok(Settings {
        managed,
        skills: Vec::deserialize(&doc["skills"])?,
        accounts: Option::deserialize(dirs)?.unwrap_or_default(),
        buffer: doc["compaction"]["buffer"].as_u64().ok_or_else(invalid)?,
    })
}

fn browser(rt: &Runtime) -> Finding {
    let reply = rt.probe(&rt.home.join(".local/bin/browse"), &["status", "--json"]);
    let data = json(&reply);
    if reply.code == Some(0) {
        match data["connected"].as_bool() {
            Some(true) => return row(Opencode, "browser", Status::Ok, "connected"),
            Some(false) => {
                return row(Opencode, "browser", Failed, "disconnected").repair("browse status");
            }
            None if data["setup"]["installed"] == true && data["relay"]["running"] == false => {
                return row(Opencode, "browser", Status::Ok, "idle (starts on demand)");
            }
            None => {}
        }
    }
    row(Opencode, "browser", Failed, "status unavailable").repair("browse status")
}

fn providers(rt: &Runtime, cli: &Path, rows: &mut Vec<Finding>) {
    let models = rt.probe(cli, &["api", "get", "/api/model"]);
    let catalog = json(&models);
    let Some(models) = catalog["data"].as_array().filter(|list| {
        models.code == Some(0)
            && list.iter().all(|m| {
                m["providerID"].is_string()
                    && m["enabled"].is_boolean()
                    && m["status"].is_string()
                    && m.get("type").is_none_or(Value::is_string)
            })
    }) else {
        rows.push(row(Opencode, "models", Failed, "catalog unavailable").repair("Open /models"));
        return;
    };
    let enabled: Vec<_> = models
        .iter()
        .filter(|m| {
            m["enabled"] == true
                && m["status"] != "deprecated"
                && m.get("type").is_none_or(|t| t == "chat")
        })
        .filter_map(|m| m["providerID"].as_str())
        .collect();
    let providers: HashSet<_> = enabled.iter().copied().collect();
    rows.push(if providers.is_empty() {
        row(Opencode, "models", Failed, "no enabled chat models")
            .repair("Open /connect, then /models")
    } else {
        row(
            Opencode,
            "models",
            Status::Ok,
            format!(
                "{} enabled chat models across {} providers",
                enabled.len(),
                providers.len()
            ),
        )
    });
    let auth = rt.probe(cli, &["auth", "list", "--format", "json"]);
    let data = json(&auth);
    let Some(connections) = data.as_array().filter(|list| {
        auth.code == Some(0)
            && list
                .iter()
                .all(|c| c["id"].is_string() && c["connections"].is_array())
    }) else {
        rows.push(
            row(
                Opencode,
                "credentials",
                Failed,
                "cannot read integration status",
            )
            .repair("Open /connect"),
        );
        return;
    };
    let count = connections
        .iter()
        .filter(|c| {
            c["id"].as_str().is_some_and(|id| providers.contains(id))
                && c["connections"].as_array().is_some_and(|a| !a.is_empty())
        })
        .count();
    rows.push(if count == 0 {
        row(
            Opencode,
            "credentials",
            Unknown,
            "No matching stored connection; external authentication possible",
        )
    } else {
        row(
            Opencode,
            "credentials",
            Status::Ok,
            format!("Stored connections for {count} matching providers"),
        )
    });
}

fn servers(rt: &Runtime, cli: &Path, desktop: bool, managed: &[String], rows: &mut Vec<Finding>) {
    let reply = rt.probe(cli, &["api", "get", "/api/mcp"]);
    let data = json(&reply);
    let Some(entries) = data["data"].as_array().filter(|list| {
        reply.code == Some(0)
            && list
                .iter()
                .all(|e| e["name"].is_string() && e["status"]["status"].is_string())
    }) else {
        rows.push(
            row(Opencode, "server", Failed, "MCP status unavailable").repair(if desktop {
                "Check OpenCode server status"
            } else {
                "opencode service status"
            }),
        );
        return;
    };
    rows.push(row(Opencode, "server", Status::Ok, "reachable"));
    for name in managed {
        let state = entries
            .iter()
            .find(|e| e["name"] == *name)
            .and_then(|e| e["status"]["status"].as_str());
        rows.push(match state {
            Some("connected") => row(Opencode, name, Status::Ok, "connected"),
            Some("needs_auth") => row(Opencode, name, NeedsLogin, "authentication required")
                .repair(format!("Open /mcps and sign in to {name}")),
            Some("pending") => row(Opencode, name, Unknown, "pending"),
            _ => row(
                Opencode,
                name,
                Failed,
                match state {
                    Some("disabled") => "disabled",
                    None => "missing",
                    _ => "connection failed",
                },
            )
            .repair(format!("Check {name} in /mcps")),
        });
    }
}

pub(super) fn findings(
    rt: &Runtime,
    repo: &Path,
    profile: Selection,
    plugins: &Category<Plugin>,
) -> Vec<Finding> {
    let facts = profile.facts();
    let desktop = desktop(rt);
    let app = desktop.is_some();
    let Some(cli) = desktop.or_else(|| rt.find("opencode")) else {
        if !facts.devbox && !facts.workstation {
            return Vec::new();
        }
        return vec![
            row(Opencode, "installation", Failed, "missing").repair(if facts.devbox {
                "Install the OpenCode CLI"
            } else {
                "Install OpenCode"
            }),
        ];
    };
    let mut rows = vec![row(
        Opencode,
        "installation",
        Status::Ok,
        if app { "OpenCode" } else { "CLI" },
    )];
    let settings = match settings(rt, repo, profile, plugins) {
        Ok(settings) => {
            rows.push(row(
                Opencode,
                "configuration",
                Status::Ok,
                format!("synchronized; compaction buffer {}", settings.buffer),
            ));
            settings
        }
        Err(_) => {
            rows.push(
                row(
                    Opencode,
                    "configuration",
                    Failed,
                    "cannot verify generated files",
                )
                .repair("Check local edits and run mise run agents:sync"),
            );
            Settings::default()
        }
    };
    if facts.workstation && settings.managed.iter().any(|s| s == "browse") {
        rows.push(browser(rt));
    }
    harness::accounts(rt, &settings.accounts, &mut rows);
    let status = rt.probe(&cli, &["service", "status"]);
    if status.code != Some(0) || url::Url::parse(status.stdout.trim()).is_err() {
        rows.push(service::stopped(rt, app));
        return rows;
    }
    service::versions(rt, &cli, facts.devbox, &mut rows);
    if !settings.skills.is_empty() {
        let catalog = rt.probe(&cli, &["api", "get", "/api/skill"]);
        rows.push(
            match (catalog.code == Some(0))
                .then(|| skills::stale(&settings.skills, &json(&catalog)))
                .flatten()
            {
                None => row(
                    Opencode,
                    "skills",
                    Unknown,
                    "cannot compare the running catalog",
                ),
                Some(0) => row(
                    Opencode,
                    "skills",
                    Status::Ok,
                    "running catalog matches checkout",
                ),
                Some(count) => row(
                    Opencode,
                    "skills",
                    Failed,
                    format!("{count} skill entries differ from disk"),
                )
                .repair("Run /reload in OpenCode, then recheck the catalog"),
            },
        );
    }
    providers(rt, &cli, &mut rows);
    servers(rt, &cli, app, &settings.managed, &mut rows);
    rows
}
