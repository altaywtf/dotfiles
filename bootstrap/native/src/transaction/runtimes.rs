use super::{Selection, Transaction, checked};
use std::env;
use std::io::{self, Error};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) fn runtimes(home: &Path, args: &[String]) -> Result<String, (u8, String)> {
    let apply = match args {
        [action] if action == "apply" => true,
        [action] if action == "check" => false,
        _ => return Err((2, "Usage: dotfiles runtimes apply|check".into())),
    };
    let tx = Transaction::begin(home, &["plan", "apply"].map(String::from))
        .map_err(|e| (3, e.to_string()))?;
    tx.converge_runtimes(apply)
        .map_err(|e| (1, e.to_string()))?;
    Ok("runtime checks passed".into())
}

fn executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn browser(report: &str) -> io::Result<()> {
    let invalid = || Error::other("Missing Playwright Chromium headless shell");
    let mut lines = report.lines();
    lines
        .find(|line| line.contains("Headless Shell "))
        .ok_or_else(invalid)?;
    let root = Path::new(
        lines
            .next()
            .and_then(|s| s.trim().strip_prefix("Install location:"))
            .ok_or_else(invalid)?
            .trim(),
    );
    let archive = lines
        .next()
        .and_then(|s| s.trim().strip_prefix("Download url:"))
        .and_then(|s| s.rsplit_once('/'))
        .and_then(|(_, file)| file.strip_suffix(".zip"))
        .ok_or_else(invalid)?;
    if !root.is_absolute()
        || !root.join("INSTALLATION_COMPLETE").is_file()
        || !archive.starts_with("chrome-headless-shell-")
        || !executable(&root.join(archive).join("chrome-headless-shell"))
    {
        return Err(invalid());
    }
    Ok(())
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

    pub(super) fn mise_data(home: &Path) -> io::Result<PathBuf> {
        let data = env::var_os("MISE_DATA_DIR")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                env::var_os("XDG_DATA_HOME")
                    .filter(|s| !s.is_empty())
                    .map(|d| PathBuf::from(d).join("mise"))
            })
            .unwrap_or_else(|| home.join(".local/share/mise"));
        if !data.is_absolute() {
            return Err(Error::other("Absolute mise data path required"));
        }
        Ok(data)
    }

    fn mise(&self, args: &[&str]) -> io::Result<Command> {
        let config = self.runtime_config()?;
        let data = Self::mise_data(&self.home)?;
        let path = env::var_os("PATH").unwrap_or_default();
        let paths =
            env::join_paths(std::iter::once(data.join("shims")).chain(env::split_paths(&path)))
                .map_err(Error::other)?;
        let mut cmd = Command::new("mise");
        if env::var_os("XDG_DATA_HOME").is_some_and(|v| v.is_empty()) {
            cmd.env_remove("XDG_DATA_HOME");
        }
        cmd.current_dir(&self.home)
            .env("HOME", &self.home)
            .env("MISE_DATA_DIR", data)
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
        let tools = config
            .get("tools")
            .and_then(toml::Value::as_table)
            .ok_or_else(|| Error::other("Missing mise tools"))?;
        let version = crate::pin(tools.get("node").and_then(toml::Value::as_str))?;
        if apply {
            for tool in ["node", "bun"] {
                let Some(pin) = tools.get(tool) else { continue };
                let spec = format!("{tool}@{}", crate::pin(pin.as_str())?);
                let location = self.mise(&["where", &spec])?.output()?;
                if location.status.success() {
                    let root = PathBuf::from(
                        String::from_utf8(location.stdout)
                            .map_err(Error::other)?
                            .trim(),
                    );
                    if root.is_absolute()
                        && root.is_dir()
                        && !executable(&root.join("bin").join(tool))
                    {
                        self.run_mise(&["install", "--force", &spec])?;
                    }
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
        for (tool, command) in [
            ("bun", "bun"),
            ("pnpm", "pnpm"),
            ("python", "python"),
            ("ruby", "ruby"),
            ("java", "java"),
            ("go", "go"),
            ("uv", "uv"),
            ("npm:@playwright/cli", "playwright-cli"),
            ("npm:@openai/codex", "codex"),
        ] {
            if tools.contains_key(tool) {
                let path = PathBuf::from(self.output(&["which", command])?);
                if !path.is_absolute() || !executable(&path) {
                    return Err(Error::other(format!("Missing managed {command}")));
                }
            }
        }
        if tools.contains_key("npm:@playwright/cli") {
            browser(&self.output(&[
                "exec",
                "--",
                "playwright-cli",
                "install-browser",
                "chromium",
                "--only-shell",
                "--dry-run",
            ])?)?;
        }
        self.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_browser_marker_and_executable() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let report = format!(
            "Chrome Headless Shell 1\n  Install location: {}\n  Download url: https://example.org/chrome-headless-shell-linux64.zip",
            root.display()
        );
        assert!(browser(&report).is_err());
        std::fs::write(root.join("INSTALLATION_COMPLETE"), "")?;
        assert!(browser(&report).is_err());
        let dir = root.join("chrome-headless-shell-linux64");
        std::fs::create_dir(&dir)?;
        std::os::unix::fs::symlink("/bin/sh", dir.join("chrome-headless-shell"))?;
        browser(&report)
    }
}
