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

const TRUECOLOR: &str = r#"[[ "$COLORTERM" = truecolor ]]"#;
const REMOTE_PROMPT: &str = r#"[[ "$PROMPT" == *"%n@%m"* && -d "$ZSH" ]]"#;

#[derive(Debug, PartialEq, Eq)]
enum Probe {
    Login(&'static str),
    Interactive(&'static str),
    Ghostty,
    GithubAuth,
    Node,
    Android,
}

impl Transaction {
    pub fn check_shell(&self) -> io::Result<()> {
        self.check_shell_with(&zsh()?, Selection::shell_probes)
    }

    fn check_shell_with(
        &self,
        shell: &Path,
        policy: impl FnOnce(Selection) -> Vec<Probe>,
    ) -> io::Result<()> {
        self.check()?;
        if self.expected.recorded != Some(self.target) || self.target == Selection::Agent {
            return Err(Error::other("Expected a saved human profile"));
        }
        let home = &self.home;
        let path = login_path()?;
        let glab = tempfile::tempdir()?;
        let user = env::var_os("USER").unwrap_or_else(|| "unknown".into());
        let probe = |flags: &str, script: &str| -> io::Result<String> {
            let mut cmd = Command::new(shell);
            cmd.current_dir(home)
                .env_clear()
                .env("HOME", home)
                .env("USER", &user)
                .env("LOGNAME", &user)
                .env("SHELL", shell)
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
            if script == TRUECOLOR {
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
                return Err(match script {
                    TRUECOLOR => Error::other(
                        "interactive zsh does not set COLORTERM=truecolor for Ghostty SSH sessions",
                    ),
                    REMOTE_PROMPT => Error::other(
                        "devbox shells do not show user@host in PROMPT with oh-my-zsh installed",
                    ),
                    _ => Error::other(format!("zsh {flags} failed: {script}")),
                });
            }
            Ok(result.stdout.trim().into())
        };
        execute(home, &policy(self.target), probe)?;
        self.check()
    }
}

impl Selection {
    fn shell_probes(self) -> Vec<Probe> {
        self.shell_probes_for(cfg!(target_os = "macos"))
    }

    fn shell_probes_for(self, macos: bool) -> Vec<Probe> {
        if self == Self::Agent {
            return Vec::new();
        }
        let facts = self.facts();
        let mut probes = vec![
            Probe::Login("mise doctor"),
            Probe::Interactive("mise doctor"),
            Probe::Interactive(TRUECOLOR),
        ];
        if facts.devbox {
            probes.push(Probe::Interactive(REMOTE_PROMPT));
        }
        if macos && (facts.devbox || facts.workstation) {
            probes.push(Probe::Ghostty);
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
        if macos {
            commands.push("brew --version");
            if facts.personal_host {
                commands.push("asc --version");
            }
            if facts.devbox {
                commands.push("xcodes version");
            }
        }
        if facts.personal_host && (macos || cfg!(target_arch = "x86_64")) {
            commands.extend(["crabbox --version", "putilator --version", "putio version"]);
        }
        if facts.devbox || facts.workstation {
            commands.push("opencode --version");
        }
        if facts.workstation {
            commands.extend([
                "op --version",
                "grok --version",
                "/Applications/OpenCode.app/Contents/Resources/opencode-cli --version",
            ]);
        }
        if facts.tailscale {
            commands.push("tailscale status --peers=false");
        }
        probes.extend(commands.into_iter().map(Probe::Login));
        probes.extend([
            Probe::GithubAuth,
            Probe::Login("! command -v vp >/dev/null 2>&1"),
            Probe::Node,
            Probe::Android,
        ]);
        probes
    }
}

fn execute(
    home: &Path,
    probes: &[Probe],
    mut run: impl FnMut(&str, &str) -> io::Result<String>,
) -> io::Result<()> {
    for probe in probes {
        let mut login = |command: &str| run("-lic", command);
        match probe {
            Probe::Login(command) => {
                login(command)?;
            }
            Probe::Interactive(command) => {
                run("-ic", command)?;
            }
            Probe::Ghostty => {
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
            Probe::GithubAuth => {
                if login("gh auth status >/dev/null 2>&1; printf %s $?")? != "0" {
                    eprintln!("to do: GitHub login: run gh auth login");
                }
            }
            Probe::Node => check_node(login)?,
            Probe::Android => check_android(login)?,
        }
    }
    Ok(())
}

fn check_node(mut login: impl FnMut(&str) -> io::Result<String>) -> io::Result<()> {
    let root = PathBuf::from(login("mise where node")?);
    if !root.is_absolute() || !Path::new(&login("mise which node")?).starts_with(&root) {
        return Err(Error::other("Node is not owned by mise"));
    }
    for (command, expected) in [
        ("npm config get prefix", root.clone()),
        ("npm root --global", root.join("lib/node_modules")),
    ] {
        if Path::new(&login(command)?) != expected {
            return Err(Error::other(format!(
                "{command} resolves outside mise Node"
            )));
        }
    }
    // npm prepends local bin directories. Resolve links without requesting a package.
    let command = "npm exec --offline --call 'command -v node'";
    let node = PathBuf::from(login(command)?);
    let expected = root.join("bin/node").canonicalize()?;
    let metadata = expected.metadata()?;
    if !node.is_absolute()
        || node.canonicalize()? != expected
        || !expected.starts_with(root.canonicalize()?)
        || !metadata.is_file()
        || metadata.permissions().mode() & 0o111 == 0
    {
        return Err(Error::other(format!(
            "{command} resolves outside mise Node"
        )));
    }
    Ok(())
}

fn check_android(mut login: impl FnMut(&str) -> io::Result<String>) -> io::Result<()> {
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_selection_drives_the_clean_shell_without_implicit_commands() -> io::Result<()> {
        for (role, only) in [("base", "alpha --version"), ("devbox", "beta status")] {
            let tmp = tempfile::tempdir()?;
            let home = tmp.path();
            let shell = home.join("shell");
            fs::write(
                &shell,
                r#"#!/bin/sh
set -eu
test "$PWD" = "$HOME" || test "$PWD" = "/private$HOME"
test -d "$GLAB_CONFIG_DIR"
echo "$MISE_ENV $1 $2" >> "$HOME/commands"
case "$MISE_ENV $1 $2" in
    'base -lic alpha --version'|'devbox -lic beta status') exit 0;;
    *) exit 71;;
esac
"#,
            )?;
            fs::set_permissions(&shell, fs::Permissions::from_mode(0o755))?;
            let mut initial = Transaction::begin(home, &["plan", "apply", role].map(String::from))?;
            initial.select_initial()?;
            initial.finish()?;
            let tx = Transaction::begin(home, &["plan", "apply"].map(String::from))?;
            let policy = |target| match target {
                Selection::Base => vec![Probe::Login("alpha --version")],
                Selection::Devbox => vec![Probe::Login("beta status")],
                _ => panic!("unexpected profile: {target:?}"),
            };
            tx.check_shell_with(&shell, policy)?;
            let error = tx
                .check_shell_with(&shell, |target| {
                    let mut probes = policy(target);
                    probes.push(Probe::Login("mandatory --version"));
                    probes
                })
                .unwrap_err();
            assert_eq!(error.to_string(), "zsh -lic failed: mandatory --version");
            assert_eq!(
                fs::read_to_string(home.join("commands"))?,
                format!(
                    "{role} -lic {only}\n{role} -lic {only}\n{role} -lic mandatory --version\n"
                )
            );
        }
        Ok(())
    }

    #[test]
    fn npm_exec_must_resolve_to_the_physical_mise_node() -> io::Result<()> {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("mise node");
        fs::create_dir_all(root.join("bin"))?;
        let node = root.join("bin/node");
        fs::copy("/bin/sh", &node)?;
        let link = tmp.path().join("node");
        let check = || {
            check_node(|command| {
                let path = match command {
                    "mise where node" | "npm config get prefix" => root.clone(),
                    "mise which node" => node.clone(),
                    "npm root --global" => root.join("lib/node_modules"),
                    "npm exec --offline --call 'command -v node'" => link.clone(),
                    _ => panic!("unexpected probe: {command}"),
                };
                Ok(path.display().to_string())
            })
        };
        symlink("mise node/bin/node", &link)?;
        check()?;
        fs::remove_file(&link)?;
        symlink("/bin/sh", &link)?;
        assert!(
            check()
                .unwrap_err()
                .to_string()
                .contains("outside mise Node")
        );
        fs::remove_file(&node)?;
        symlink("/bin/sh", &node)?;
        assert!(check().is_err());
        Ok(())
    }

    #[test]
    fn every_human_profile_runs_exactly_its_shell_commands() -> io::Result<()> {
        use Selection::*;
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let home = root.as_path();
        let ghostty = home.join("Library/Application Support/com.mitchellh.ghostty/config");
        let android = home.join("android");
        fs::create_dir_all(ghostty.parent().unwrap())?;
        fs::create_dir(&android)?;
        fs::create_dir_all(home.join("runtime/bin"))?;
        fs::copy("/bin/sh", home.join("runtime/bin/node"))?;
        let shell = home.join("shell");
        fs::write(
            &shell,
            r#"#!/bin/sh
set -eu
echo "$1 $2" >> "$HOME/commands"
case "$2" in
    'mise where node'|'npm config get prefix') echo "$HOME/runtime";;
    'mise which node'|"npm exec --offline --call 'command -v node'") echo "$HOME/runtime/bin/node";;
    'npm root --global') echo "$HOME/runtime/lib/node_modules";;
    'gh auth status '*) echo 0;;
    'printf %s "$ANDROID_HOME"') echo "$HOME/android";;
    'command -v adb') echo "$HOME/android/platform-tools/adb";;
    'command -v emulator') echo "$HOME/android/emulator/emulator";;
    'command -v sdkmanager') echo "$HOME/android/cmdline-tools/latest/bin/sdkmanager";;
    '[[ "$COLORTERM" = truecolor ]]') test "$TERM" = xterm-ghostty;;
esac
"#,
        )?;
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o755))?;
        let dir = home.join(".config/dotfiles");
        fs::create_dir_all(&dir)?;
        for (target, devbox, desktop, host, network) in [
            (Base, false, false, false, false),
            (BasePersonal, false, false, false, false),
            (Devbox, true, false, false, true),
            (DevboxPersonal, true, false, true, true),
            (DevboxManaged, true, false, false, false),
            (Workstation, false, true, false, false),
            (WorkstationPersonal, false, true, true, true),
        ] {
            let mac = cfg!(target_os = "macos");
            if (!mac && desktop) || (mac && target == DevboxManaged) {
                continue;
            }
            fs::write(dir.join("profile"), target.name())?;
            let tx = Transaction::begin(home, &["plan", "apply"].map(String::from))?;
            let probes = target.shell_probes();
            let ghost = mac && (devbox || desktop);
            assert_eq!(probes.contains(&Probe::Ghostty), ghost);
            if ghost {
                fs::write(
                    &ghostty,
                    "shell-integration-features = ssh-env,ssh-terminfo\n",
                )?;
            }
            let mut expected = vec![
                ("-lic", "mise doctor"),
                ("-ic", "mise doctor"),
                ("-ic", r#"[[ "$COLORTERM" = truecolor ]]"#),
            ];
            if devbox {
                expected.push(("-ic", r#"[[ "$PROMPT" == *"%n@%m"* && -d "$ZSH" ]]"#));
            }
            let mut login = vec![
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
            if mac {
                login.push("brew --version");
            }
            if mac && host {
                login.push("asc --version");
            }
            if mac && devbox {
                login.push("xcodes version");
            }
            if host && (mac || cfg!(target_arch = "x86_64")) {
                login.extend(["crabbox --version", "putilator --version", "putio version"]);
            }
            if devbox || desktop {
                login.push("opencode --version");
            }
            if desktop {
                login.extend([
                    "op --version",
                    "grok --version",
                    "/Applications/OpenCode.app/Contents/Resources/opencode-cli --version",
                ]);
            }
            if network {
                login.push("tailscale status --peers=false");
            }
            login.extend([
                "gh auth status >/dev/null 2>&1; printf %s $?",
                "! command -v vp >/dev/null 2>&1",
                "mise where node",
                "mise which node",
                "npm config get prefix",
                "npm root --global",
                "npm exec --offline --call 'command -v node'",
                "printf %s \"$ANDROID_HOME\"",
                "command -v adb",
                "command -v emulator",
                "command -v sdkmanager",
            ]);
            expected.extend(login.into_iter().map(|script| ("-lic", script)));
            let log = home.join("commands");
            fs::write(&log, "")?;
            tx.check_shell_with(&shell, Selection::shell_probes)?;
            let observed = fs::read_to_string(log)?;
            assert_eq!(
                observed.lines().collect::<Vec<_>>(),
                expected
                    .into_iter()
                    .map(|(flags, script)| format!("{flags} {script}"))
                    .collect::<Vec<_>>(),
                "{target:?}"
            );
            if ghost {
                fs::remove_file(&ghostty)?;
            }
        }
        Ok(())
    }

    #[test]
    fn macos_shell_probes_follow_the_role_on_every_test_platform() {
        use Probe::{Ghostty, Interactive, Login};
        use Selection::*;

        let common = Base.shell_probes_for(true);
        let mut expected_common = Base.shell_probes_for(false);
        let auth = expected_common
            .iter()
            .position(|p| *p == Probe::GithubAuth)
            .unwrap();
        expected_common.insert(auth, Login("brew --version"));
        assert_eq!(common, expected_common);
        assert!(Agent.shell_probes_for(true).is_empty());
        const PROMPT: Probe = Interactive(r#"[[ "$PROMPT" == *"%n@%m"* && -d "$ZSH" ]]"#);
        const NETWORK: Probe = Login("tailscale status --peers=false");
        const DESKTOP: Probe =
            Login("/Applications/OpenCode.app/Contents/Resources/opencode-cli --version");
        for (selection, expected) in [
            (BasePersonal, vec![]),
            (
                Devbox,
                vec![
                    PROMPT,
                    Ghostty,
                    Login("xcodes version"),
                    Login("opencode --version"),
                    NETWORK,
                ],
            ),
            (
                DevboxPersonal,
                vec![
                    PROMPT,
                    Ghostty,
                    Login("asc --version"),
                    Login("xcodes version"),
                    Login("crabbox --version"),
                    Login("putilator --version"),
                    Login("putio version"),
                    Login("opencode --version"),
                    NETWORK,
                ],
            ),
            (
                Workstation,
                vec![
                    Ghostty,
                    Login("opencode --version"),
                    Login("op --version"),
                    Login("grok --version"),
                    DESKTOP,
                ],
            ),
            (
                WorkstationPersonal,
                vec![
                    Ghostty,
                    Login("asc --version"),
                    Login("crabbox --version"),
                    Login("putilator --version"),
                    Login("putio version"),
                    Login("opencode --version"),
                    Login("op --version"),
                    Login("grok --version"),
                    DESKTOP,
                    NETWORK,
                ],
            ),
        ] {
            let mut extra = selection.shell_probes_for(true);
            for probe in &common {
                let index = extra.iter().position(|p| p == probe).unwrap();
                extra.remove(index);
            }
            assert_eq!(extra, expected, "{selection:?}");
        }
    }

    #[test]
    fn ghostty_requires_an_active_ssh_integration_line() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let config = tmp
            .path()
            .join("Library/Application Support/com.mitchellh.ghostty/config");
        fs::create_dir_all(config.parent().unwrap())?;
        let check = || {
            execute(tmp.path(), &[Probe::Ghostty], |_, _| {
                panic!("unexpected shell")
            })
        };
        assert_eq!(check().unwrap_err().kind(), io::ErrorKind::NotFound);
        let line = "shell-integration-features = ssh-env,ssh-terminfo";
        for invalid in [format!("# {line}"), format!("{line}-other")] {
            fs::write(&config, invalid)?;
            assert_eq!(
                check().unwrap_err().to_string(),
                "Ghostty SSH integration is not configured"
            );
        }
        fs::write(config, format!("font-size = 16\r\n{line}\r\n"))?;
        check()
    }

    #[test]
    fn unrelated_interactive_commands_keep_their_own_failure() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().canonicalize()?;
        let shell = home.join("zsh");
        fs::write(&shell, "#!/bin/sh\nexit 23\n")?;
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o700))?;
        let mut tx = Transaction::begin(&home, &["plan", "apply", "base"].map(String::from))?;
        tx.select_initial()?;
        for command in ["echo $COLORTERM", "echo $PROMPT"] {
            let error = tx
                .check_shell_with(&shell, |_| vec![Probe::Interactive(command)])
                .unwrap_err();
            assert_eq!(error.to_string(), format!("zsh -ic failed: {command}"));
        }
        Ok(())
    }

    #[test]
    fn callers_supply_every_tool_and_an_unavailable_shared_tool_fails() {
        let home = tempfile::tempdir().unwrap();
        for command in ["alpha --version", "beta status"] {
            let mut probes = vec![Probe::Login(command)];
            let mut observed = Vec::new();
            let mut run = |flags: &str, script: &str| {
                assert_eq!(flags, "-lic");
                observed.push(script.to_owned());
                if script != command {
                    return Err(Error::other(script.to_owned()));
                }
                Ok(String::new())
            };
            execute(home.path(), &probes, &mut run).unwrap();
            probes.push(Probe::Login("shared --version"));
            let failure = execute(home.path(), &probes, run).unwrap_err();
            assert_eq!(failure.to_string(), "shared --version");
            assert_eq!(observed, [command, command, "shared --version"]);
        }
    }

    #[test]
    fn dedicated_and_managed_accounts_skip_unowned_tools() {
        assert!(Selection::Agent.shell_probes().is_empty());
        let opencode = Probe::Login("opencode --version");
        let network = Probe::Login("tailscale status --peers=false");
        for (target, cli, tailscale) in [
            (Selection::Base, false, false),
            (Selection::BasePersonal, false, false),
            (Selection::Devbox, true, true),
            (Selection::DevboxManaged, true, false),
            (Selection::DevboxPersonal, true, true),
            (Selection::Workstation, true, false),
            (Selection::WorkstationPersonal, true, true),
        ] {
            let probes = target.shell_probes();
            assert_eq!(probes.contains(&opencode), cli, "{target:?}");
            assert_eq!(probes.contains(&network), tailscale, "{target:?}");
        }
    }
}
