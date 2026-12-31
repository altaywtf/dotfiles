use super::{Lock, Selection, Transaction, catalog, checked};
use crate::clients::{Clients, PluginMode, recall};
use std::{
    env,
    fs::DirBuilder,
    io::{self, Error},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

fn client(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .filter(|p| p.is_absolute())
        .map(|dir| dir.join(name))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

fn desktop(home: &Path) -> bool {
    if !Path::new("/Applications/OpenCode.app/Contents/Resources/opencode-cli").is_file() {
        return false;
    }
    let uid = rustix::process::getuid().as_raw().to_string();
    std::process::Command::new("/usr/bin/dscacheutil")
        .args(["-q", "user", "-a", "uid", &uid])
        .output()
        .is_ok_and(|out| {
            out.status.success()
                && String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .filter_map(|line| line.strip_prefix("dir: "))
                    .any(|dir| Path::new(dir) == home)
        })
}

fn config(key: &str, default: PathBuf) -> io::Result<PathBuf> {
    let path = env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or(default);
    if !path.is_absolute() {
        return Err(Error::other(format!("Absolute {key} required")));
    }
    Ok(path)
}

fn combine(results: impl IntoIterator<Item = io::Result<()>>) -> io::Result<()> {
    let failures: Vec<_> = results
        .into_iter()
        .filter_map(Result::err)
        .map(|e| e.to_string())
        .collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(Error::other(failures.join("\n")))
    }
}

impl Transaction {
    pub fn check_agents(&self, repo: &Path) -> io::Result<()> {
        self.check()?;
        if self.expected.recorded != Some(self.target) || self.target == Selection::Agent {
            return Err(Error::other("Expected a saved human profile"));
        }
        let home = &self.home;
        let plugins = catalog::load(repo, home, self.target)?.plugins;
        let clients = Clients::discover(home);
        let entries =
            clients.selected_rules(&home.join(".local/state/dotfiles/agents"), repo, &plugins)?;
        let codex = config("CODEX_HOME", home.join(".codex"))?;
        let opencode = config("XDG_CONFIG_HOME", home.join(".config"))?.join("opencode");
        combine([
            clients.check_rules(home, &codex, &entries),
            clients.shared_plugins(home, &opencode, self.target, &entries, PluginMode::Check),
            self.check(),
        ])
    }

    pub fn sync_agents(&self, repo: &Path, update: bool) -> io::Result<()> {
        self.check()?;
        if self.expected.recorded != Some(self.target) || self.target == Selection::Agent {
            return Err(Error::other("Expected a saved human profile"));
        }
        let home = &self.home;
        let dir = home.join(".local/state/dotfiles/agents");
        if !checked(&dir, true)? {
            DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        }
        let _lock = Lock::at(
            dir.join("sync.lock"),
            Duration::from_secs(900),
            std::thread::sleep,
        )?;
        self.check()?;
        let catalog = catalog::load(repo, home, self.target)?;
        let codex = config("CODEX_HOME", home.join(".codex"))?;
        let opencode = config("XDG_CONFIG_HOME", home.join(".config"))?.join("opencode");
        let clients = Clients::discover(home);
        println!("Profile: {}", self.target.name());
        let layers = |overlay: &catalog::Overlay| {
            let mut names = catalog.layers.clone();
            if matches!(overlay, catalog::Overlay::Replace(_)) {
                names.push("local");
            }
            names.join(", ")
        };
        println!("Plugin layers: {}", layers(&catalog.plugins.overlay));
        println!("MCP layers: {}", layers(&catalog.mcps.overlay));
        if catalog.ignored_skills {
            eprintln!(
                "Ignoring skills in agents/local.json: ship them in a plugin instead. Installed copies stay but no longer update."
            );
        }
        let skills = if let Some(path) = client("recall") {
            combine(
                [
                    ("claude", clients.claude.is_some()),
                    ("codex", clients.codex.is_some() || clients.opencode),
                ]
                .into_iter()
                .filter(|(_, active)| *active)
                .map(|(target, _)| recall(&path, target)),
            )
        } else {
            Ok(())
        };
        self.check()?;
        let plugins = clients.plugins(&dir, repo, &catalog.plugins, update, |entries| {
            self.check()?;
            combine([
                clients.claude_rules(home, entries),
                clients.codex_rules(home, &codex, entries),
                clients.shared_plugins(
                    home,
                    &opencode,
                    self.target,
                    entries,
                    if update {
                        PluginMode::Update
                    } else {
                        PluginMode::Sync
                    },
                ),
            ])
        });
        self.check()?;
        let servers = clients.mcps(home, &dir, repo, &catalog.mcps);
        combine([
            skills.map_err(|e| Error::other(format!("Skill sync failed: {e}"))),
            plugins.map_err(|e| Error::other(format!("Plugin sync failed: {e}"))),
            servers.map_err(|e| Error::other(format!("MCP sync failed: {e}"))),
            self.check(),
        ])
    }
}

impl Clients {
    fn discover(home: &Path) -> Self {
        Self {
            claude: client("claude"),
            codex: client("codex"),
            opencode: client("opencode").is_some() || desktop(home),
            grok: client("grok").is_some(),
        }
    }
}

const USAGE: &str = "Usage: dotfiles agents check|sync [--profile PROFILE] [--update (sync only)]";
pub(crate) fn run(home: &Path, args: &[String]) -> Result<String, (u8, String)> {
    let usage = || (2, USAGE.to_string());
    let mut args = args.iter().map(String::as_str);
    let check = match args.next() {
        Some("sync") => false,
        Some("check") => true,
        Some("-h" | "--help") => return Ok(USAGE.into()),
        _ => return Err(usage()),
    };
    let mut expected = None;
    let mut update = false;
    while let Some(arg) = args.next() {
        match arg {
            "--update" if !check => update = true,
            "--profile" if expected.is_none() => {
                let name = args.next().ok_or_else(usage)?;
                expected = Some(
                    serde_json::from_value::<Selection>(name.into())
                        .map_err(|_| (2, format!("{USAGE}\nUnsupported expected profile")))?,
                );
            }
            "-h" | "--help" => return Ok(USAGE.into()),
            _ => return Err((2, format!("{USAGE}\nUnknown or repeated argument"))),
        }
    }
    let tx = Transaction::begin(home, &["plan".into(), "apply".into()])
        .map_err(|e| (3, e.to_string()))?;
    if let Some(profile) = expected
        && profile != tx.target
    {
        return Err((
            3,
            format!(
                "Expected profile {} but the profile marker contains {}",
                profile.name(),
                tx.target.name()
            ),
        ));
    }
    if tx.expected.pending.is_some()
        || tx.expected.recorded != Some(tx.target)
        || tx.target == Selection::Agent
    {
        return Err((
            3,
            "Agent sync requires a matching saved human profile".into(),
        ));
    }
    if check {
        tx.check_agents(Path::new("."))
            .map_err(|e| (1, e.to_string()))?;
        return Ok("Checked agent rules and managed plugin settings".into());
    }
    tx.sync_agents(Path::new("."), update)
        .map_err(|e| (1, format!("Sync failed: {e}")))?;
    Ok("Done.".into())
}
