use rustix::process::getuid;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

mod agent;
pub mod audit;
pub mod clients;
mod codex;
#[cfg(target_os = "macos")]
mod darwin;
mod devbox_services;
mod doctor;
mod hygiene;
mod identity;
pub mod ownership;
mod plan;
mod schedule;
pub mod supervisor;
mod transaction;
mod transcripts;
mod updates;
pub use transaction::Transaction;
pub use transaction::catalog;

fn pin(value: Option<&str>) -> io::Result<String> {
    let value = value.ok_or_else(|| io::Error::other("missing runtime pin"))?;
    if value.split('.').count() != 3
        || !value
            .split('.')
            .all(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(io::Error::other("invalid runtime version"));
    }
    Ok(value.to_owned())
}

fn tool_pin(source: &Path, name: &str) -> io::Result<String> {
    let tools: toml::Value = toml::from_str(&fs::read_to_string(
        source.join(".chezmoitemplates/mise.toml"),
    )?)
    .map_err(io::Error::other)?;
    pin(tools
        .get("tools")
        .and_then(|v| v.get(name))
        .and_then(toml::Value::as_str))
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Selection {
    Agent,
    Base,
    #[serde(rename = "base personal")]
    BasePersonal,
    Devbox,
    #[serde(rename = "devbox personal")]
    DevboxPersonal,
    #[serde(rename = "devbox managed")]
    DevboxManaged,
    Workstation,
    #[serde(rename = "workstation personal")]
    WorkstationPersonal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    from: Selection,
    to: Selection,
}

fn checked(path: &Path, directory: bool) -> io::Result<bool> {
    let info = match fs::symlink_metadata(path) {
        Ok(info) => info,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let valid_type = if directory {
        info.is_dir()
    } else {
        info.is_file() && info.nlink() == 1
    };
    if !valid_type || info.uid() != getuid().as_raw() || info.mode() & 0o022 != 0 {
        return Err(io::Error::other(format!("unsafe path: {}", path.display())));
    }
    Ok(true)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct State {
    recorded: Option<Selection>,
    pending: Option<Pending>,
}

fn inspect(home: &Path) -> io::Result<State> {
    if !home.is_absolute() {
        return Err(io::Error::other("absolute HOME required"));
    }
    let config = home.join(".config");
    let dir = config.join("dotfiles");
    let marker = dir.join("profile");
    let pending = dir.join("profile.pending");
    let read = || -> io::Result<Option<String>> {
        if checked(&config, true)? && checked(&dir, true)? && checked(&marker, false)? {
            return fs::read_to_string(&marker).map(Some);
        }
        Ok(None)
    };
    let raw = read()?;
    let recorded = raw
        .as_deref()
        .map(|line| {
            let name = line
                .strip_suffix("\r\n")
                .or_else(|| line.strip_suffix('\n'))
                .unwrap_or(line);
            Selection::deserialize(serde_json::Value::from(name))
                .map_err(|_| io::Error::other("corrupt profile marker"))
        })
        .transpose()?;
    let pending = if checked(&pending, false)? {
        let Pending { from, to } = serde_json::from_slice(&fs::read(pending)?)?;
        if from == to
            || [from, to].contains(&Selection::Agent)
            || ![Some(from), Some(to)].contains(&recorded)
        {
            return Err(io::Error::other("inconsistent profile and profile.pending"));
        }
        Some(Pending { from, to })
    } else {
        None
    };
    if read()? != raw {
        return Err(io::Error::other("profile changed during inspection; retry"));
    }
    Ok(State { recorded, pending })
}

pub fn run() -> Result<String, (u8, String)> {
    let args = env::args_os()
        .skip(1)
        .map(|a| {
            a.into_string()
                .map_err(|_| (2, "invalid argument".to_owned()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let home = PathBuf::from(env::var_os("HOME").unwrap_or_default());
    #[cfg(target_os = "macos")]
    if let [cmd, binary, job, ..] = args.as_slice()
        && cmd == "launch-updater"
        && job == "software-update"
    {
        return Err((
            1,
            darwin::updater::launch(&home, binary, &args[2..]).to_string(),
        ));
    }
    if let [cmd, rest @ ..] = args.as_slice()
        && cmd == "audit"
    {
        return audit::run(&home, rest);
    }
    if let [cmd, rest @ ..] = args.as_slice()
        && cmd == "devbox-services"
    {
        return devbox_services::run(&home, rest);
    }
    if let [command, name] = args.as_slice()
        && command == "profile-data"
    {
        let selection: Selection = serde_json::from_value(serde_json::Value::String(name.clone()))
            .map_err(|_| (2, format!("unsupported profile: {name}")))?;
        return Ok(serde_json::json!({"profile": selection.facts()}).to_string());
    }
    if let [cmd, rest @ ..] = args.as_slice()
        && cmd == "schedule"
    {
        return schedule::run(&home, rest);
    }
    if args == ["converge"] {
        return transaction::converge::run(&home);
    }
    if let [cmd, rest @ ..] = args.as_slice()
        && cmd == "hygiene"
    {
        return hygiene::run(&home, rest);
    }
    if let [job, separator, command, rest @ ..] = args.as_slice()
        && job == "software-update"
        && separator == "--"
        && !command.is_empty()
    {
        return updates::run(&home, command, rest);
    }
    if matches!(
        args.first().map(String::as_str),
        Some("apply" | "check" | "maintain")
    ) {
        return transaction::profile_command(&home, args);
    }
    if let [cmd, rest @ ..] = &args[..]
        && cmd == "agents"
    {
        if let [action, options @ ..] = rest
            && action == "doctor"
        {
            return doctor::run(&home, options);
        }
        return transaction::sync::run(&home, rest);
    }
    if let [command, rest @ ..] = &args[..]
        && command == "runtimes"
    {
        return transaction::runtimes(&home, rest);
    }
    #[cfg(target_os = "macos")]
    if let [cmd, rest @ ..] = &args[..]
        && cmd == "darwin"
    {
        return darwin::run(&home, rest);
    }
    if let [cmd, rest @ ..] = args.as_slice()
        && cmd == "transcripts"
    {
        return transcripts::run(&home, rest);
    }
    if args == ["configure-codex"] {
        return codex::configure(&home).map_err(|e| (1, e.to_string()));
    }
    if args
        .first()
        .is_some_and(|cmd| matches!(cmd.as_str(), "files" | "diff"))
    {
        return transaction::files(&home, args);
    }
    if let [cmd, rest @ ..] = &args[..]
        && cmd == "identity"
    {
        return identity::run(&home, rest);
    }
    if let [command, action] = &args[..]
        && command == "agent"
    {
        return agent::run(&home, action);
    }
    let request = plan::Request::parse(&args)?;
    let state = inspect(&home).map_err(|e| (3, e.to_string()))?;
    request.resolve(state)
}
