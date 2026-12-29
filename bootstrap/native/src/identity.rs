use crate::checked;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::{self, DirBuilder, File};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::Path;
use tempfile::NamedTempFile;
mod application;
mod human;
pub(crate) mod sudo;

const INVALID: &str = "Invalid identity TOML: check principal and SSH or GitHub App settings";
const IO: &str =
    "Cannot read or provision local identity; check paths, permissions and identity record";

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
enum Manifest {
    Human {
        principal: Principal,
        ssh: Option<Keys>,
    },
    Application {
        principal: Bot,
        github: Github,
        git: Git,
    },
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Principal {
    name: String,
    email: String,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Keys {
    authentication: String,
    signing: String,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Bot {
    kind: String,
    name: String,
    email: String,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Github {
    provider: String,
    app_id: std::num::NonZeroU64,
    installations: Vec<Installation>,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Installation {
    account: String,
    id: std::num::NonZeroU64,
    patterns: Vec<String>,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Git {
    transport: String,
    signing: String,
}

fn chars(value: &str, extra: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

fn slug(value: &str) -> bool {
    chars(value, "-") && !value.starts_with('-')
}

fn key(path: &str) -> bool {
    path.strip_prefix("~/.ssh/").is_some_and(|file| {
        chars(file, "_.-") && file.as_bytes()[0].is_ascii_alphanumeric() && !file.ends_with(".pub")
    })
}

fn valid_email(email: &str) -> bool {
    email
        .split_once('@')
        .is_some_and(|(user, domain)| chars(user, "_.+-") && chars(domain, "_.-"))
}

impl Principal {
    fn valid(&self) -> bool {
        !self.name.is_empty()
            && self.name.trim() == self.name
            && !self.name.chars().any(char::is_control)
            && !self.name.contains(['<', '>'])
            && valid_email(&self.email)
    }
}

impl Manifest {
    fn valid(&self) -> bool {
        match self {
            Self::Human { principal, ssh } => {
                principal.valid()
                    && ssh
                        .as_ref()
                        .is_none_or(|s| key(&s.authentication) && key(&s.signing))
            }
            Self::Application {
                principal,
                github,
                git,
            } => {
                let mut accounts = std::collections::HashSet::new();
                principal.kind == "application"
                    && slug(&principal.name)
                    && principal
                        .email
                        .strip_suffix(&format!(
                            "+{}[bot]@users.noreply.github.com",
                            principal.name
                        ))
                        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
                    && github.provider == "gh-app-auth"
                    && git.transport == "https"
                    && git.signing == "github-api"
                    && !github.installations.is_empty()
                    && github.installations.iter().all(|i| {
                        slug(&i.account)
                            && accounts.insert(i.account.to_ascii_lowercase())
                            && !i.patterns.is_empty()
                            && i.patterns.iter().all(|p| {
                                p.strip_prefix(&format!("github.com/{}/", i.account))
                                    .is_some_and(|repo| {
                                        repo == "*"
                                            || (chars(repo, "_.-") && !matches!(repo, "." | ".."))
                                    })
                            })
                    })
            }
        }
    }

    fn read(path: &Path, private: bool) -> Result<Self, &'static str> {
        if !checked(path, false).map_err(|_| IO)?
            || (private && fs::metadata(path).map_err(|_| IO)?.mode() & 0o077 != 0)
        {
            return Err(IO);
        }
        let data: Self =
            toml::from_str(&fs::read_to_string(path).map_err(|_| IO)?).map_err(|_| INVALID)?;
        data.valid().then_some(data).ok_or(INVALID)
    }
}

fn init_input(options: &[String]) -> Option<&str> {
    let options = match options {
        [first, rest @ ..] if first == "--json" => rest,
        [rest @ .., last] if last == "--json" => rest,
        _ => options,
    };
    let input = match options {
        [flag, value] if flag == "--from" && (value == "-" || !value.starts_with('-')) => {
            value.as_str()
        }
        [flag] => flag.strip_prefix("--from=")?,
        _ => return None,
    };
    (!input.is_empty()).then_some(input)
}

fn inspect(
    home: &Path,
    args: &[String],
    completed: &mut Vec<&'static str>,
) -> Result<serde_json::Value, &'static str> {
    let text = home.to_str().ok_or("Absolute UTF-8 HOME required")?;
    if !home.is_absolute()
        || text.contains(['%', '#', '"'])
        || text.chars().any(char::is_whitespace)
    {
        return Err("Absolute HOME required");
    }
    for dir in [".config", ".config/dotfiles", ".config/git", ".ssh"] {
        checked(&home.join(dir), true).map_err(|_| IO)?;
    }
    if let [action, options @ ..] = args
        && action == "configure-git"
    {
        return human::configure_git(home, options, completed, |key| std::env::var(key).ok());
    }
    checked(&home.join(".config/fnox"), true).map_err(|_| IO)?;
    let dir = home.join(".config/dotfiles");
    let path = dir.join("identity.toml");
    let usage = "identity init --from FILE | plan | apply | doctor | show [--json]";
    let input = match args {
        [action, options @ ..] if action == "init" => init_input(options).ok_or(usage)?,
        [action, options @ ..]
            if matches!(action.as_str(), "show" | "plan" | "doctor" | "apply")
                && (options.is_empty() || matches!(options, [flag] if flag == "--json")) =>
        {
            if !checked(&path, false).map_err(|_| IO)? {
                if action != "show" {
                    return Err("Run identity init --from FILE first");
                }
                return human::inspect(home, None, None, action, completed);
            }
            let _lock = if action == "apply" {
                Some(
                    crate::transaction::Lock::acquire(home, std::time::Duration::ZERO)
                        .map_err(|_| "Cannot lock the profile for identity setup")?,
                )
            } else {
                None
            };
            return match Manifest::read(&path, true)? {
                Manifest::Application {
                    principal, github, ..
                } => application::inspect(home, &principal, &github, action, completed),
                Manifest::Human { principal, ssh } => {
                    human::inspect(home, Some(principal), ssh, action, completed)
                }
            };
        }
        _ => return Err(usage),
    };
    let data = Manifest::read(Path::new(input), false)?;
    if !checked(&path, false).map_err(|_| IO)? {
        let text = toml::to_string(&data).map_err(|_| INVALID)?;
        save(&path, &text, "manifest.create", completed)?;
    }
    if Manifest::read(&path, true)? != data {
        return Err("Identity already initialized with another manifest");
    }
    Ok(json!({"status":"initialized","completed":completed,"manifest":path}))
}

fn save(
    path: &Path,
    text: &str,
    label: &'static str,
    completed: &mut Vec<&'static str>,
) -> Result<(), &'static str> {
    let dir = path.parent().ok_or(IO)?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|_| IO)?;
    let parent = File::open(dir).map_err(|_| IO)?;
    let mut file = NamedTempFile::new_in(dir).map_err(|_| IO)?;
    file.write_all(text.as_bytes()).map_err(|_| IO)?;
    file.as_file().sync_all().map_err(|_| IO)?;
    match file.persist_noclobber(path) {
        Ok(_) => {
            completed.push(label);
            parent.sync_all().map_err(|_| IO)
        }
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(_) => Err(IO),
    }
}

pub(super) fn run(home: &Path, args: &[String]) -> Result<String, (u8, String)> {
    if let [action, options @ ..] = args
        && action == "sudo"
    {
        return sudo::run(home, options);
    }
    let mut completed = Vec::new();
    inspect(home, args, &mut completed)
        .map_err(|error| {
            println!(
                "{}",
                json!({"status":"failed","completed":completed,"error":error})
            );
            (1, String::new())
        })
        .and_then(|report| {
            if args.first().is_some_and(|s| s == "doctor") && report["status"] == "changes_required"
            {
                println!("{report}");
                return Err((1, String::new()));
            }
            Ok(report.to_string())
        })
}
