use super::{Selection, Transaction, checked, store};
use serde::Serialize;
use serde_json::{Map, Value};
use std::{fs, io, path::Path};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Facts {
    pub(crate) personal: bool,
    pub(crate) devbox: bool,
    pub(crate) workstation: bool,
    managed: bool,
    pub(crate) personal_host: bool,
    pub(super) tailscale: bool,
    agent: bool,
}

impl Selection {
    pub(crate) fn facts(self) -> Facts {
        use Selection::*;
        let personal = matches!(self, BasePersonal | DevboxPersonal | WorkstationPersonal);
        let devbox = matches!(self, Devbox | DevboxPersonal | DevboxManaged);
        let workstation = matches!(self, Workstation | WorkstationPersonal);
        let managed = self == DevboxManaged;
        let personal_host = personal && (devbox || workstation);
        Facts {
            personal,
            devbox,
            workstation,
            managed,
            personal_host,
            tailscale: personal_host || (devbox && !managed),
            agent: self == Agent,
        }
    }
}

type Settings = Map<String, Value>;
const MCP: &str = "ENABLE_CLAUDEAI_MCP_SERVERS";
const URL: &str = "ANTHROPIC_BASE_URL";
const HELPER: &str = "apiKeyHelper";

fn environment(settings: &Settings) -> io::Result<Settings> {
    match settings.get("env") {
        None | Some(Value::Null) => Ok(Settings::new()),
        Some(Value::Object(env)) => Ok(env.clone()),
        _ => Err(io::Error::other("invalid Claude environment")),
    }
}

fn matches_gateway(path: &Path, settings: &Settings, env: &Settings) -> io::Result<bool> {
    if !checked(path, false)? {
        return Ok(false);
    }
    let gateway: Settings = serde_json::from_slice(&fs::read(path)?)?;
    let field = |key: &str| {
        gateway
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| io::Error::other("invalid gateway settings"))
    };
    let key = field("keyCommand")?;
    let base = field("baseUrl")?;
    Ok(settings.get(HELPER).and_then(Value::as_str) == Some(key)
        && env.get(URL).and_then(Value::as_str) == Some(base.strip_suffix("/v1").unwrap_or(base)))
}

impl Transaction {
    pub fn cleanup_personal(&self, source: &Path) -> io::Result<()> {
        self.check()?;
        let Some(change) = self.expected.pending else {
            return Ok(());
        };
        let before = change.from.facts();
        let after = change.to.facts();
        let personal = before.personal && !after.personal;
        let gateway = before.personal_host && !after.personal_host;
        if cfg!(target_os = "macos") {
            if before.devbox && !after.devbox {
                eprintln!(
                    "Photos analysis remains disabled. To restore it, run launchctl enable gui/$(id -u)/com.apple.photoanalysisd"
                );
            }
            if (before.devbox || before.workstation) && !(after.devbox || after.workstation) {
                eprintln!(
                    "Review the retained Ghostty settings at ~/Library/Application Support/com.mitchellh.ghostty/config"
                );
            }
        } else if !before.managed && after.managed {
            eprintln!(
                "An enabled maintenance timer keeps running. To stop it, run mise run maintenance:disable"
            );
        }
        if personal || gateway {
            self.clean_settings(personal, gateway)?;
        }
        if gateway && cfg!(target_os = "macos") {
            self.clean_plist(source, before)?;
        }
        Ok(())
    }

    fn clean_settings(&self, personal: bool, gateway: bool) -> io::Result<()> {
        let dir = self.home.join(".claude");
        let path = dir.join("settings.json");
        if !checked(&dir, true)? || !checked(&path, false)? {
            return Ok(());
        }
        let original = fs::read(&path)?;
        let mut settings: Settings = serde_json::from_slice(&original)?;
        let config = self.home.join(".config/dotfiles");
        let local = config.join("claude-settings.json");
        let overrides: Settings = if super::fragments::validate(&local, false)? {
            serde_json::from_slice(&fs::read(local)?)?
        } else {
            Settings::new()
        };
        let local_env = environment(&overrides)?;
        let mut env = environment(&settings)?;
        let mut changed = false;
        if personal && env.contains_key(MCP) {
            if env[MCP] == "false" && !local_env.contains_key(MCP) {
                env.remove(MCP);
                changed = true;
            } else {
                eprintln!("Kept modified or unverified Claude MCP preference; review manually");
            }
        }
        if gateway && (settings.contains_key(HELPER) || env.contains_key(URL)) {
            if !overrides.contains_key(HELPER)
                && !local_env.contains_key(URL)
                && matches_gateway(&config.join("gatewai.json"), &settings, &env)?
            {
                settings.remove(HELPER);
                env.remove(URL);
                changed = true;
            } else {
                eprintln!("Kept modified or unverified Claude gateway settings; review manually");
            }
        }
        if changed {
            settings.insert("env".into(), Value::Object(env));
            let mut bytes = serde_json::to_vec_pretty(&settings)?;
            bytes.push(b'\n');
            self.check()?;
            if !checked(&dir, true)? || !checked(&path, false)? || fs::read(&path)? != original {
                return Err(io::Error::other("settings changed during cleanup"));
            }
            store(&dir, "settings.json", &bytes)?;
        }
        Ok(())
    }

    fn clean_plist(&self, source: &Path, before: Facts) -> io::Result<()> {
        let library = self.home.join("Library");
        let agents = library.join("LaunchAgents");
        let path = agents.join("local.dotfiles.opencode.plist");
        let present = || {
            Ok::<_, io::Error>(
                checked(&library, true)? && checked(&agents, true)? && checked(&path, false)?,
            )
        };
        if !present()? {
            return Ok(());
        }
        let result = std::process::Command::new(&self.renderer)
            .env("HOME", &self.home)
            .arg("--source")
            .arg(source)
            .arg("--destination")
            .arg(&self.home)
            .arg("--override-data")
            .arg(serde_json::json!({"profile":before}).to_string())
            .arg("cat")
            .arg(&path)
            .output()?;
        if !result.status.success() || result.stdout.is_empty() {
            return Err(io::Error::other("cannot render previous startup plist"));
        }
        self.check()?;
        if present()? && fs::read(&path)? == result.stdout {
            fs::remove_file(path)?;
        } else {
            eprintln!(
                "Kept modified or unverified {}; review manually",
                path.display()
            );
        }
        Ok(())
    }
}
