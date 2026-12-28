use rustix::process::getuid;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Selection {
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

#[derive(Deserialize)]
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

fn profile(home: &Path) -> io::Result<String> {
    if !home.is_absolute() {
        return Err(io::Error::other("absolute HOME required"));
    }
    let config = home.join(".config");
    let dir = config.join("dotfiles");
    let marker = dir.join("profile");
    let pending = dir.join("profile.pending");
    if !checked(&config, true)? || !checked(&dir, true)? || !checked(&marker, false)? {
        return Err(io::Error::other("no recorded profile"));
    }
    let raw = fs::read_to_string(&marker)?;
    let name = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(&raw);
    let recorded = Selection::deserialize(serde_json::Value::from(name))
        .map_err(|_| io::Error::other("corrupt profile marker"))?;
    if checked(&pending, false)? {
        let Pending { from, to } = serde_json::from_slice(&fs::read(pending)?)?;
        if from == to || [from, to].contains(&Selection::Agent) || ![from, to].contains(&recorded) {
            return Err(io::Error::other("inconsistent profile and profile.pending"));
        }
        let target = serde_json::to_value(to)?;
        let args = target
            .as_str()
            .ok_or_else(|| io::Error::other("invalid target"))?
            .replace(' ', " --");
        return Err(io::Error::other(format!(
            "profile switch pending; resume with ./dotfiles apply {args} --switch-profile"
        )));
    }
    if !checked(&marker, false)? || fs::read_to_string(marker)? != raw {
        return Err(io::Error::other("profile changed during inspection; retry"));
    }
    Ok(name.to_owned())
}

fn main() -> ExitCode {
    if !env::args_os().skip(1).eq(["profile"]) {
        eprintln!("Usage: dotfiles profile");
        return ExitCode::from(2);
    }
    let home = PathBuf::from(env::var_os("HOME").unwrap_or_default());
    match profile(&home) {
        Ok(name) => {
            println!("{name}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(3)
        }
    }
}
