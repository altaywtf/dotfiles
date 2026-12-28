use super::{Selection, Transaction, checked, inspect, transaction::store};
use serde::{Deserialize, Serialize};
use std::fs::{self, DirBuilder};
use std::io::{self, Error};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use wait_timeout::ChildExt;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    trusted_config_paths: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tools {
    node: String,
    #[serde(rename = "github:anomalyco/tear")]
    tear: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    tools: Tools,
    settings: Option<Settings>,
}

struct Pins {
    node: String,
    tear: String,
    pnpm: String,
    summarize: String,
}

fn pin(value: Option<&str>) -> io::Result<String> {
    let value = value.ok_or_else(|| Error::other("missing agent runtime pin"))?;
    if value.split('.').count() != 3
        || !value
            .split('.')
            .all(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(Error::other("invalid runtime version"));
    }
    Ok(value.to_owned())
}

fn pins(root: &Path) -> io::Result<Pins> {
    let tools: toml::Value = toml::from_str(&fs::read_to_string(
        root.join("chezmoi/.chezmoitemplates/mise.toml"),
    )?)
    .map_err(Error::other)?;
    let package: serde_json::Value = serde_json::from_slice(&fs::read(root.join("package.json"))?)?;
    let agent: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("bootstrap/agent.json"))?)?;
    Ok(Pins {
        node: pin(Some(fs::read_to_string(root.join(".node-version"))?.trim()))?,
        tear: pin(tools
            .get("tools")
            .and_then(|v| v.get("github:anomalyco/tear"))
            .and_then(toml::Value::as_str))?,
        pnpm: pin(package["packageManager"]
            .as_str()
            .and_then(|s| s.strip_prefix("pnpm@")))?,
        summarize: pin(agent["@steipete/summarize"].as_str())?,
    })
}

enum Operation {
    Configure(String),
    Install(String),
    Package(String),
    Reshim,
}

struct Plan {
    bin: PathBuf,
    changes: Vec<&'static str>,
    operations: Vec<Operation>,
    original: Option<String>,
}

fn config(home: &Path) -> io::Result<Option<String>> {
    let dir = home.join(".config/mise");
    let path = dir.join("config.toml");
    if checked(&home.join(".config"), true)? && checked(&dir, true)? && checked(&path, false)? {
        return fs::read_to_string(path).map(Some);
    }
    Ok(None)
}

fn version(path: &Path, flag: &str, desired: String) -> bool {
    Command::new(path).arg(flag).output().is_ok_and(|out| {
        out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == desired
    })
}

fn plan(home: &Path, mise: &Path, pins: Pins) -> io::Result<Plan> {
    let original = config(home)?;
    let mut cfg = original
        .as_deref()
        .map(toml::from_str::<Config>)
        .transpose()
        .map_err(|_| Error::other("invalid agent mise configuration"))?;
    if !mise.is_absolute() {
        return Err(Error::other("absolute mise data directory required"));
    }
    let installs = mise.join("installs");
    let node = installs.join("node").join(&pins.node);
    let bin = node.join("bin");
    let mut changes = Vec::new();
    let mut operations = Vec::new();
    let mut step = |label, op| {
        changes.push(label);
        operations.push(op);
    };
    if !cfg
        .as_ref()
        .is_some_and(|c| c.tools.node == pins.node && c.tools.tear.as_ref() == Some(&pins.tear))
    {
        let next = Config {
            tools: Tools {
                node: pins.node.clone(),
                tear: Some(pins.tear.clone()),
            },
            settings: cfg.take().and_then(|c| c.settings),
        };
        step(
            "mise.config",
            Operation::Configure(toml::to_string(&next).map_err(Error::other)?),
        );
    }
    if !version(
        &installs
            .join("github-anomalyco-tear")
            .join(&pins.tear)
            .join("tear"),
        "--version",
        format!("tear {}", pins.tear),
    ) {
        step(
            "tear.install",
            Operation::Install(format!("github:anomalyco/tear@{}", pins.tear)),
        );
    }
    if !version(&bin.join("node"), "-v", format!("v{}", pins.node)) {
        step(
            "node.install",
            Operation::Install(format!("node@{}", pins.node)),
        );
    }
    for (name, version, command, label) in [
        ("pnpm", pins.pnpm, "pnpm", "pnpm.install"),
        (
            "@steipete/summarize",
            pins.summarize,
            "summarize",
            "summarize.install",
        ),
    ] {
        let file = node
            .join("lib/node_modules")
            .join(name)
            .join("package.json");
        let installed = if file.try_exists()? {
            let info: serde_json::Value = serde_json::from_slice(&fs::read(file)?)?;
            info["version"]
                .as_str()
                .ok_or_else(|| Error::other("invalid installed package"))?
                == version
        } else {
            false
        };
        if !installed || !bin.join(command).try_exists()? {
            step(label, Operation::Package(format!("{name}@{version}")));
        }
    }
    if !changes.is_empty()
        || ["node", "pnpm", "summarize", "tear"]
            .iter()
            .any(|name| !mise.join("shims").join(name).exists())
    {
        changes.push("mise.reshim");
        operations.push(Operation::Reshim);
    }
    Ok(Plan {
        bin,
        changes,
        operations,
        original,
    })
}

impl Plan {
    fn apply(&self, home: &Path) -> io::Result<()> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let paths = std::env::join_paths(
            std::iter::once(self.bin.clone()).chain(std::env::split_paths(&path)),
        )
        .map_err(Error::other)?;
        for op in &self.operations {
            let mut cmd = Command::new("mise");
            match op {
                Operation::Configure(bytes) => {
                    let dir = home.join(".config/mise");
                    DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
                    if config(home)? != self.original {
                        return Err(Error::other("mise config changed during setup"));
                    }
                    store(&dir, "config.toml", bytes.as_bytes())?;
                    continue;
                }
                Operation::Install(spec) => {
                    cmd.args(["install", spec]);
                }
                Operation::Package(spec) => {
                    cmd = Command::new(self.bin.join("npm"));
                    cmd.args(["install", "--global", spec]);
                }
                Operation::Reshim => {
                    cmd.arg("reshim");
                }
            }
            let mut child = cmd
                .current_dir(home)
                .env("CI", "true")
                .env("PATH", &paths)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()?;
            match child.wait_timeout(Duration::from_secs(180))? {
                Some(status) if status.success() => (),
                Some(status) => {
                    return Err(Error::other(format!("agent installation failed: {status}")));
                }
                None => {
                    let _ = child.kill();
                    child.wait()?;
                    return Err(Error::other("agent installation timed out"));
                }
            }
        }
        Ok(())
    }
}

pub fn run(home: &Path, action: &str) -> Result<String, (u8, String)> {
    if !matches!(action, "apply" | "diff" | "check") {
        return Err((2, "Usage: dotfiles agent diff|apply|check".into()));
    }
    if !cfg!(target_os = "linux") {
        return Err((2, "agent requires Linux".into()));
    }
    let fail = |e: Error| (1, e.to_string());
    let mut tx = if action == "apply" {
        Some(
            Transaction::begin(home, &["plan", "apply", "agent"].map(String::from))
                .map_err(fail)?,
        )
    } else {
        None
    };
    let state = inspect(home).map_err(fail)?;
    if state.pending.is_some()
        || state.recorded.is_some_and(|s| s != Selection::Agent)
        || (action == "check" && state.recorded.is_none())
    {
        return Err((2, "agent requires a dedicated account".into()));
    }
    let mise = std::env::var_os("MISE_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_DATA_HOME").map(|dir| PathBuf::from(dir).join("mise")))
        .unwrap_or_else(|| home.join(".local/share/mise"));
    let mut plan = plan(home, &mise, pins(Path::new(".")).map_err(fail)?).map_err(fail)?;
    if state.recorded.is_none() {
        plan.changes.push("profile.record");
    }
    if let Some(tx) = tx.as_mut() {
        tx.select_initial().map_err(fail)?;
        plan.apply(home).map_err(fail)?;
    }
    if let Some(tx) = tx {
        tx.finish().map_err(fail)?;
    }
    let json = serde_json::json!({"changes":plan.changes}).to_string();
    if action == "check" && !plan.changes.is_empty() {
        println!("{json}");
        return Err((1, "Agent runtime differs".into()));
    }
    Ok(json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_cold_plan_does_not_write_and_rejects_unrelated_configuration() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let root = Path::new("../..");
        let data = home.join("custom-mise");
        let cold = plan(home, &data, pins(root).unwrap()).unwrap();
        assert!(cold.bin.starts_with(data.join("installs/node")));
        assert_eq!(
            cold.changes,
            [
                "mise.config",
                "tear.install",
                "node.install",
                "pnpm.install",
                "summarize.install",
                "mise.reshim"
            ]
        );
        assert!(!home.join(".config").exists());
        let dir = home.join(".config/mise");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .unwrap();
        let file = dir.join("config.toml");
        let Operation::Configure(text) = &cold.operations[0] else {
            panic!()
        };
        store(&dir, "config.toml", text.as_bytes()).unwrap();
        assert!(
            !plan(home, &data, pins(root).unwrap())
                .unwrap()
                .changes
                .contains(&"mise.config")
        );
        store(
            &dir,
            "config.toml",
            format!("{text}\n[env]\nEXTRA='keep'\n").as_bytes(),
        )
        .unwrap();
        assert!(plan(home, &data, pins(root).unwrap()).is_err());
        assert!(cold.apply(home).is_err());
        fs::remove_file(&file).unwrap();
        symlink(home.join("missing"), file).unwrap();
        assert!(plan(home, &data, pins(root).unwrap()).is_err());
    }
}
