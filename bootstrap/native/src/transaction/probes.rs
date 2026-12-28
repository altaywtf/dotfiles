use super::{Selection, Transaction};
use crate::clients::capture;
use std::{
    env, fs,
    io::{self, Error},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

fn zsh() -> io::Result<PathBuf> {
    env::var_os("DOTFILES_ZSH_BIN")
        .into_iter()
        .chain(env::var_os("SHELL").filter(|s| Path::new(s).ends_with("zsh")))
        .map(PathBuf::from)
        .chain(
            [
                "/opt/homebrew/bin/zsh",
                "/usr/local/bin/zsh",
                "/usr/bin/zsh",
                "/bin/zsh",
            ]
            .map(PathBuf::from),
        )
        .find(|path| {
            path.is_absolute()
                && path
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .ok_or_else(|| Error::other("No zsh found; set DOTFILES_ZSH_BIN"))
}

fn login_path() -> io::Result<std::ffi::OsString> {
    let mut paths = Vec::new();
    for prefix in env::var_os("HOMEBREW_PREFIX")
        .map(PathBuf::from)
        .into_iter()
        .chain(["/opt/homebrew", "/usr/local"].map(PathBuf::from))
    {
        let bin = prefix.join("bin");
        if prefix.is_absolute() && bin.is_dir() && !paths.contains(&bin) {
            paths.extend([bin, prefix.join("sbin")]);
        }
    }
    paths.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from));
    env::join_paths(paths).map_err(Error::other)
}

impl Transaction {
    pub fn check_shell(&self) -> io::Result<()> {
        self.check()?;
        if self.expected.recorded != Some(self.target) || self.target == Selection::Agent {
            return Err(Error::other("Expected a saved human profile"));
        }
        let home = &self.home;
        let shell = zsh()?;
        let path = login_path()?;
        let glab = tempfile::tempdir()?;
        let user = env::var_os("USER").unwrap_or_else(|| "unknown".into());
        let probe = |flags: &str, script: &str| -> io::Result<String> {
            let mut cmd = Command::new(&shell);
            cmd.current_dir(home)
                .env_clear()
                .env("HOME", home)
                .env("USER", &user)
                .env("LOGNAME", &user)
                .env("SHELL", &shell)
                .env("PATH", &path)
                .env("GLAB_CONFIG_DIR", glab.path())
                .env("TMPDIR", env::temp_dir())
                .env("MISE_ENV", self.target.mise_env());
            for key in [
                "TERM",
                "LANG",
                "LC_ALL",
                "HOMEBREW_PREFIX",
                "ZDOTDIR",
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
                "XDG_STATE_HOME",
                "XDG_CACHE_HOME",
                "MISE_CONFIG_DIR",
                "MISE_DATA_DIR",
                "MISE_GLOBAL_CONFIG_FILE",
                "MISE_TRUSTED_CONFIG_PATHS",
            ] {
                if let Some(value) = env::var_os(key).filter(|v| !v.is_empty()) {
                    cmd.env(key, value);
                }
            }
            if script.contains("COLORTERM") {
                cmd.env("TERM", "xterm-ghostty");
            }
            let result = capture(cmd.args([flags, script]), "zsh")?;
            if script == "mise doctor"
                && [&result.stdout, &result.stderr]
                    .iter()
                    .any(|s| s.contains("tool paths are not first in PATH"))
            {
                return Err(Error::other(format!(
                    "mise tool paths are not first in PATH ({flags})"
                )));
            }
            if result.code != Some(0) {
                return Err(Error::other(format!("zsh {flags} failed: {script}")));
            }
            Ok(result.stdout.trim().into())
        };
        let login = |s| probe("-lic", s);
        let facts = self.target.facts();
        login("mise doctor")?;
        probe("-ic", "mise doctor")?;
        probe("-ic", r#"[[ "$COLORTERM" = truecolor ]]"#)?;
        if facts.devbox {
            probe("-ic", r#"[[ "$PROMPT" == *"%n@%m"* && -d "$ZSH" ]]"#)?;
        }
        if cfg!(target_os = "macos") && (facts.devbox || facts.workstation) {
            let text = fs::read_to_string(
                home.join("Library/Application Support/com.mitchellh.ghostty/config"),
            )?;
            if !text
                .lines()
                .any(|line| line == "shell-integration-features = ssh-env,ssh-terminfo")
            {
                return Err(Error::other("Ghostty SSH integration is not configured"));
            }
        }
        let mut commands = vec![
            "age --version",
            "chezmoi --version",
            "gh --version",
            "git --version",
            "mise --version",
            "jq --version",
            "rg --version",
            "node --version",
            "pnpm --version",
            "npm --version",
            "playwright-cli --version",
            "ruby --version",
            "python --version",
            "python -c 'import yaml'",
            "uv --version",
            "gh stack --help",
            "bun --version",
            "java -version",
            "codex --version",
            "claude --version",
            "glab --version",
            "aws --version",
            "topgrade --version",
        ];
        if cfg!(target_os = "macos") {
            commands.push("brew --version");
            if facts.personal_host {
                commands.push("asc --version");
            }
            if facts.devbox {
                commands.push("xcodes version");
            }
        }
        if facts.personal_host && cfg!(any(target_os = "macos", target_arch = "x86_64")) {
            commands.extend(["crabbox --version", "putemu --version", "putio version"]);
        }
        if facts.devbox {
            commands.push("opencode --version");
        }
        if facts.workstation {
            commands.extend([
                "op --version",
                "/Applications/OpenCode.app/Contents/Resources/opencode-cli --version",
            ]);
        }
        if facts.tailscale {
            commands.push("tailscale status --peers=false");
        }
        for command in commands {
            login(command)?;
        }
        if login("gh auth status >/dev/null 2>&1; printf %s $?")? != "0" {
            eprintln!("to do: GitHub login: run gh auth login");
        }
        login("! command -v vp >/dev/null 2>&1")?;
        let root = PathBuf::from(login("mise where node")?);
        if !root.is_absolute() || !Path::new(&login("mise which node")?).starts_with(&root) {
            return Err(Error::other("Node is not owned by mise"));
        }
        for (command, expected) in [
            ("npm config get prefix", root.clone()),
            ("npm root --global", root.join("lib/node_modules")),
            (
                "npm exec --yes -- node -p process.execPath",
                root.join("bin/node"),
            ),
        ] {
            if Path::new(&login(command)?) != expected {
                return Err(Error::other(format!(
                    "{command} resolves outside mise Node"
                )));
            }
        }
        let android = PathBuf::from(login("printf %s \"$ANDROID_HOME\"")?);
        if cfg!(target_os = "macos") || !android.as_os_str().is_empty() {
            if !android.is_absolute() || !android.is_dir() {
                return Err(Error::other("ANDROID_HOME is missing"));
            }
            for (command, relative) in [
                ("command -v adb", "platform-tools/adb"),
                ("command -v emulator", "emulator/emulator"),
                (
                    "command -v sdkmanager",
                    "cmdline-tools/latest/bin/sdkmanager",
                ),
            ] {
                if Path::new(&login(command)?) != android.join(relative) {
                    return Err(Error::other(format!(
                        "{command} resolves outside ANDROID_HOME"
                    )));
                }
            }
        }
        self.check()
    }
}
