use super::{Selection, Transaction, checked};
use std::env;
use std::io::{self, Error};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) fn runtimes(home: &Path, action: &str) -> Result<String, (u8, String)> {
    if !matches!(action, "apply" | "check") {
        return Err((2, "Usage: dotfiles runtimes apply|check".into()));
    }
    let tx = Transaction::begin(home, &["plan", "apply"].map(String::from))
        .map_err(|e| (3, e.to_string()))?;
    tx.converge_runtimes(action == "apply")
        .map_err(|e| (1, e.to_string()))?;
    Ok("managed runtimes ready".into())
}

impl Transaction {
    fn runtime_config(&self) -> io::Result<PathBuf> {
        self.check()?;
        if self.expected.recorded != Some(self.target) || self.target == Selection::Agent {
            return Err(Error::other(
                "Apply a human profile before configuring runtimes",
            ));
        }
        let config = self.home.join(".config/mise/config.toml");
        if !checked(&self.home.join(".config/mise"), true)? || !checked(&config, false)? {
            return Err(Error::other("Missing managed mise configuration"));
        }
        Ok(config)
    }

    fn mise(&self, args: &[&str]) -> io::Result<Command> {
        let config = self.runtime_config()?;
        let data = env::var_os("MISE_DATA_DIR")
            .map(PathBuf::from)
            .or_else(|| env::var_os("XDG_DATA_HOME").map(|d| PathBuf::from(d).join("mise")))
            .unwrap_or_else(|| self.home.join(".local/share/mise"));
        if !data.is_absolute() {
            return Err(Error::other("Absolute mise data path required"));
        }
        let path = env::var_os("PATH").unwrap_or_default();
        let paths =
            env::join_paths(std::iter::once(data.join("shims")).chain(env::split_paths(&path)))
                .map_err(Error::other)?;
        let mut cmd = Command::new("mise");
        cmd.current_dir(&self.home)
            .env("HOME", &self.home)
            .env("PATH", paths)
            .env("MISE_ENV", self.target.mise_env())
            .env("MISE_GLOBAL_CONFIG_FILE", config)
            .env_remove("MISE_CONFIG_FILE")
            .args(args);
        Ok(cmd)
    }

    fn output(&self, args: &[&str]) -> io::Result<String> {
        let result = self.mise(args)?.output()?;
        if !result.status.success() {
            return Err(Error::other(format!("mise {} failed", args.join(" "))));
        }
        Ok(String::from_utf8(result.stdout)
            .map_err(Error::other)?
            .trim()
            .to_owned())
    }

    fn run_mise(&self, args: &[&str]) -> io::Result<()> {
        if !self.mise(args)?.status()?.success() {
            return Err(Error::other(format!("mise {} failed", args.join(" "))));
        }
        Ok(())
    }

    fn verify_node(&self, version: &str) -> io::Result<()> {
        let node = PathBuf::from(self.output(&["which", "node"])?);
        let root = PathBuf::from(self.output(&["where", "node"])?);
        if !node.is_absolute()
            || !root.is_absolute()
            || !node.canonicalize()?.starts_with(root.canonicalize()?)
        {
            return Err(Error::other("Expected a working mise-managed Node runtime"));
        }
        let output = Command::new(node)
            .current_dir(&self.home)
            .arg("--version")
            .output()?;
        if !output.status.success()
            || String::from_utf8_lossy(&output.stdout).trim() != format!("v{version}")
        {
            return Err(Error::other("Unexpected managed Node version"));
        }
        Ok(())
    }

    pub fn converge_runtimes(&self, apply: bool) -> io::Result<()> {
        let config = std::fs::read_to_string(self.runtime_config()?)?;
        let config: toml::Value =
            toml::from_str(&config).map_err(|_| Error::other("Invalid mise configuration"))?;
        let version = crate::pin(
            config
                .get("tools")
                .and_then(|t| t.get("node"))
                .and_then(toml::Value::as_str),
        )?;
        if apply {
            let spec = format!("node@{version}");
            let location = self.mise(&["where", &spec])?.output()?;
            if location.status.success() {
                let root = PathBuf::from(
                    String::from_utf8(location.stdout)
                        .map_err(Error::other)?
                        .trim(),
                );
                if root.is_absolute() && root.is_dir() && !root.join("bin/node").try_exists()? {
                    self.run_mise(&["install", "--force", &spec])?;
                }
            }
            self.run_mise(&["install"])?;
            self.verify_node(&version)?;
            self.run_mise(&["run", "--global", "dotfiles:runtime-packages"])?;
        }
        let missing = self.output(&["ls", "--current", "--missing", "--no-header"])?;
        if !missing.is_empty() {
            return Err(Error::other(format!(
                "mise reports missing tools:\n{missing}"
            )));
        }
        self.verify_node(&version)?;
        self.check()
    }
}
