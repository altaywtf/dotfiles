use super::{IO, Keys, Principal, checked, save};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, DirBuilder};
use std::io::{Read, Seek};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use wait_timeout::ChildExt;

const TASKS: [&str; 3] = [
    "github.register_authentication_key",
    "github.register_signing_key",
    "1password.backup",
];
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Serialize, Deserialize, Default)]
struct Identifiers {
    authentication: String,
    signing: String,
    age: String,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    #[serde(flatten)]
    keys: Identifiers,
    paths: Keys,
    pending: Vec<String>,
}

fn private(path: &Path) -> Result<bool> {
    if !checked(path, false).map_err(|_| IO)? {
        return Ok(false);
    }
    if fs::metadata(path).map_err(|_| IO)?.mode() & 0o077 != 0 {
        return Err("Identity file permissions must be owner-only");
    }
    Ok(true)
}

fn run(home: &Path, program: &str, args: &[&str]) -> Result<String> {
    let mut result = tempfile::tempfile().map_err(|_| IO)?;
    let mut child = Command::new(program)
        .env_clear()
        .env("HOME", home)
        .env("PATH", std::env::var_os("PATH").ok_or(IO)?)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .current_dir(home)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(result.try_clone().map_err(|_| IO)?)
        .spawn()
        .map_err(|_| "Missing identity tool")?;
    let status = match child.wait_timeout(Duration::from_secs(15)) {
        Ok(Some(status)) => status,
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Identity tool timed out");
        }
    };
    if !status.success() {
        if status.code() == Some(1)
            && program == "git"
            && args
                .iter()
                .any(|arg| matches!(*arg, "--get" | "--get-regexp"))
        {
            return Ok(String::new());
        }
        return Err("Identity tool failed");
    }
    result.rewind().map_err(|_| IO)?;
    let mut output = String::new();
    result.read_to_string(&mut output).map_err(|_| IO)?;
    Ok(output.trim().to_owned())
}

fn string(path: &Path) -> Result<&str> {
    path.to_str().ok_or(IO)
}

fn generate(home: &Path, path: &Path, role: Option<&str>) -> Result<()> {
    let dir = path.parent().ok_or(IO)?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|_| IO)?;
    let staging = tempfile::tempdir_in(dir).map_err(|_| IO)?;
    let key = staging.path().join("new");
    if let Some(role) = role {
        run(
            home,
            "ssh-keygen",
            &[
                "-q",
                "-t",
                "ed25519",
                "-N",
                "",
                "-C",
                role,
                "-f",
                string(&key)?,
            ],
        )?;
    } else {
        run(home, "age-keygen", &["-o", string(&key)?])?;
    }
    if !private(&key)? {
        return Err(IO);
    }
    fs::hard_link(&key, path).map_err(|_| IO)?;
    staging.close().map_err(|_| IO)
}

fn expand(home: &Path, value: &str) -> PathBuf {
    value
        .strip_prefix("~/")
        .map_or_else(|| PathBuf::from(value), |p| home.join(p))
}

fn ssh_path(home: &Path, value: &str) -> Result<String> {
    let path = expand(home, value);
    let name = string(Path::new(path.file_name().ok_or(IO)?))?;
    if path != home.join(".ssh").join(name)
        || !super::key(&format!("~/.ssh/{name}"))
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "config" | "config.local" | "github.config" | "known_hosts" | "authorized_keys"
        )
    {
        return Err("Unsupported SSH path");
    }
    Ok(string(&path)?.to_owned())
}

fn github_config(key: &str) -> String {
    format!(
        "# dotfiles: github-ssh begin\nHost github.com\n  HostName github.com\n  User git\n  IdentityFile {key}\n  IdentitiesOnly yes\n  IdentityAgent none\n  AddKeysToAgent no\n# dotfiles: github-ssh end\n"
    )
}

fn github_settings(home: &Path, managed: bool) -> Result<String> {
    let github = home.join(".ssh/github.config");
    if !checked(&github, false).map_err(|_| IO)? {
        return Ok(String::new());
    }
    let config = fs::read_to_string(github).map_err(|_| IO)?;
    let auth = authentication(&config);
    if managed && !config.is_empty() && (auth.is_empty() || config != github_config(auth)) {
        return Err("Review unmanaged SSH directives in ~/.ssh/github.config");
    }
    Ok(config)
}

fn authentication(config: &str) -> &str {
    config
        .lines()
        .find_map(|l| l.trim().strip_prefix("IdentityFile "))
        .unwrap_or("")
}

fn git_value(home: &Path, file: &Path, key: &str) -> Result<String> {
    run(
        home,
        "git",
        &["config", "--file", string(file)?, "--get", key],
    )
}

fn fingerprint(home: &Path, path: &Path) -> Result<String> {
    run(home, "ssh-keygen", &["-lf", string(path)?])?
        .split_whitespace()
        .nth(1)
        .filter(|s| s.starts_with("SHA256:"))
        .map(str::to_owned)
        .ok_or("Invalid SSH key")
}

struct Steps<'a> {
    apply: bool,
    planned: Vec<&'static str>,
    completed: &'a mut Vec<&'static str>,
}

impl Steps<'_> {
    fn step(&mut self, name: &'static str, op: impl FnOnce() -> Result<()>) -> Result<()> {
        if self.apply {
            op()?;
            self.completed.push(name);
        } else {
            self.planned.push(name);
        }
        Ok(())
    }
}

fn create(path: &Path, text: &str) -> Result<()> {
    save(path, text, "create", &mut Vec::new())?;
    if !private(path)? || fs::read_to_string(path).map_err(|_| IO)? != text {
        return Err("Identity file changed during setup");
    }
    Ok(())
}

fn key_pair(home: &Path, path: &str, public: &Path) -> Result<(String, Option<String>)> {
    let text = match run(home, "ssh-keygen", &["-y", "-P", "", "-f", path]) {
        Err("Identity tool failed") => {
            // Encrypted OpenSSH keys still expose a public fingerprint.
            return Err(if fingerprint(home, Path::new(path)).is_ok() {
                "Key must be an unencrypted SSH private key"
            } else {
                "Key file is not an SSH private key"
            });
        }
        result => result?,
    };
    let temp = tempfile::tempdir().map_err(|_| IO)?;
    let derived = temp.path().join("derived.pub");
    fs::write(&derived, format!("{text}\n")).map_err(|_| IO)?;
    let id = fingerprint(home, &derived)?;
    if !checked(public, false).map_err(|_| IO)? {
        return Ok((id, Some(text)));
    }
    if fingerprint(home, public)? != id {
        return Err("SSH public key mismatch");
    }
    Ok((id, None))
}

fn ssh(
    home: &Path,
    paths: &Keys,
    pins: Option<&Receipt>,
    existing: &[PathBuf],
    steps: &mut Steps,
) -> Result<Identifiers> {
    let mut keys = Identifiers::default();
    for (role, path, generate_step, public_step) in [
        (
            "authentication",
            &paths.authentication,
            "ssh.authentication.generate",
            "ssh.authentication.public",
        ),
        (
            "signing",
            &paths.signing,
            "ssh.signing.generate",
            "ssh.signing.public",
        ),
    ] {
        if role == "signing" && paths.authentication == paths.signing {
            keys.signing.clone_from(&keys.authentication);
            if pins.is_some_and(|p| p.keys.signing != keys.signing) {
                return Err("SSH fingerprint changed");
            }
            continue;
        }
        let file = Path::new(path);
        let public = PathBuf::from(format!("{path}.pub"));
        if !private(file)? {
            if pins.is_some()
                || checked(&public, false).map_err(|_| IO)?
                || existing.iter().any(|p| p == file)
            {
                return Err("Restore missing SSH key");
            }
            steps.step(generate_step, || generate(home, file, Some(role)))?;
            if !steps.apply {
                steps.planned.push(public_step);
                continue;
            }
        }
        let (id, missing) = key_pair(home, path, &public)?;
        let auth = role == "authentication";
        if let Some(receipt) = pins {
            let expected = if auth {
                &receipt.keys.authentication
            } else {
                &receipt.keys.signing
            };
            if expected != &id {
                return Err("SSH fingerprint changed");
            }
        }
        if let Some(text) = missing {
            steps.step(public_step, || create(&public, &format!("{text}\n")))?;
        }
        if auth {
            keys.authentication = id;
        } else {
            keys.signing = id;
        }
    }
    let age = home.join(".config/fnox/age.txt");
    if !age.is_symlink() && !age.try_exists().map_err(|_| IO)? {
        if pins.is_some() {
            return Err("Restore missing age identity");
        }
        steps.step("age.generate", || generate(home, &age, None))?;
        if !steps.apply {
            return Ok(keys);
        }
    }
    let target = age.canonicalize().map_err(|_| IO)?;
    if !private(&target)? {
        return Err("Unsafe age identity");
    }
    keys.age = run(home, "age-keygen", &["-y", string(&target)?])?;
    if !keys.age.starts_with("age1")
        || !keys
            .age
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return Err("Expected one age recipient");
    }
    if pins.is_some_and(|p| p.keys.age != keys.age) {
        return Err("Age recipient changed");
    }
    Ok(keys)
}

mod git;
mod setup;
pub(super) use setup::configure_git;

pub(super) fn inspect(
    home: &Path,
    principal: Option<Principal>,
    ssh_input: Option<Keys>,
    action: &str,
    completed: &mut Vec<&'static str>,
) -> Result<Value> {
    let plan = evaluate(
        home,
        principal.as_ref(),
        ssh_input.as_ref(),
        false,
        &mut Vec::new(),
    )?;
    if action != "apply" {
        return Ok(plan);
    }
    let report = evaluate(
        home,
        principal.as_ref(),
        ssh_input.as_ref(),
        true,
        completed,
    )?;
    if !completed.is_empty()
        && evaluate(
            home,
            principal.as_ref(),
            ssh_input.as_ref(),
            false,
            &mut Vec::new(),
        )?["status"]
            == "changes_required"
    {
        return Err("Local identity still differs after apply");
    }
    Ok(report)
}

fn evaluate(
    home: &Path,
    principal: Option<&Principal>,
    ssh_input: Option<&Keys>,
    apply: bool,
    completed: &mut Vec<&'static str>,
) -> Result<Value> {
    let configured = principal.is_some();
    if configured {
        let profile = crate::inspect(home).map_err(|_| IO)?;
        if profile.pending.is_some()
            || profile.recorded == Some(crate::Selection::Agent)
            || checked(&home.join(".config/git/github-app.gitconfig"), false).map_err(|_| IO)?
        {
            return Err("A settled human profile is required");
        }
    }
    if configured
        && ["FNOX_AGE_KEY", "FNOX_AGE_KEY_FILE", "FNOX_CONFIG_DIR"]
            .iter()
            .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
    {
        return Err("Unset fnox key and config overrides before managing the default age identity");
    }
    let git = home.join(".gitconfig.local");
    let has_git = checked(&git, false).map_err(|_| IO)?;
    let fallback = if !configured && has_git {
        Some(Principal {
            name: git_value(home, &git, "user.name")?,
            email: git_value(home, &git, "user.email")?,
        })
    } else {
        None
    };
    let principal = principal.or(fallback.as_ref());
    let config = github_settings(home, configured)?;
    let auth = authentication(&config);
    let signing = if has_git {
        git_value(home, &git, "user.signingkey")?
    } else {
        String::new()
    };
    let receipt = home.join(".config/dotfiles/identity.json");
    let pins = if private(&receipt)? {
        let data: Receipt =
            serde_json::from_slice(&fs::read(&receipt).map_err(|_| IO)?).map_err(|_| IO)?;
        if data
            .pending
            .iter()
            .any(|task| !TASKS.contains(&task.as_str()))
        {
            return Err(IO);
        }
        Some(data)
    } else {
        None
    };
    let desired = ssh_input.or_else(|| pins.as_ref().map(|p| &p.paths));
    let paths = Keys {
        authentication: ssh_path(
            home,
            desired
                .map(|p| p.authentication.as_str())
                .unwrap_or(if auth.is_empty() {
                    "~/.ssh/identity_auth"
                } else {
                    auth
                }),
        )?,
        signing: ssh_path(
            home,
            desired
                .map(|p| p.signing.as_str())
                .unwrap_or(if signing.is_empty() {
                    "~/.ssh/identity_signing"
                } else {
                    &signing
                }),
        )?,
    };
    let mut steps = Steps {
        apply,
        planned: Vec::new(),
        completed,
    };
    let keys = ssh(
        home,
        &paths,
        pins.as_ref(),
        &[expand(home, auth), expand(home, &signing)],
        &mut steps,
    )?;
    let mut pending = pins.as_ref().map(|p| p.pending.clone()).unwrap_or_default();
    if configured && let Some(user) = principal {
        let ready = git::ready(home, user, &paths, &config, has_git)?;
        if pins.is_none() {
            pending = TASKS.iter().map(|s| s.to_string()).collect();
            steps.step("identity.record",||create(&receipt,&format!("{}\n",json!({"authentication":keys.authentication,"signing":keys.signing,"age":keys.age,"pending":pending,"paths":paths}))))?;
        }
        if !ready {
            steps.step("git.configure", || git::configure(home, user, &paths, None))?;
        }
    }
    let status = if !configured {
        "unmanaged"
    } else if !steps.planned.is_empty() {
        "changes_required"
    } else if pending.is_empty() {
        "ready"
    } else {
        "needs_authorization"
    };
    let mut report = json!({"status":status,"paths":paths,"keys":keys,"planned":steps.planned,"completed":steps.completed,"pending":pending});
    if let Some(user) = principal {
        report["principal"] = json!(user);
    }
    Ok(report)
}
