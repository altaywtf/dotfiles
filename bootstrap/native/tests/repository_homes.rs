#![cfg(feature = "test-chezmoi")]

use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

struct Fixture {
    _temp: tempfile::TempDir,
    home: PathBuf,
    source: PathBuf,
    data: Value,
}

impl Fixture {
    fn new(selection: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let home = root.join("test home");
        fs::create_dir(&home).unwrap();
        fs::create_dir(root.join("tmp")).unwrap();
        let personal = selection.ends_with(" personal");
        let devbox = selection.starts_with("devbox");
        let workstation = selection.starts_with("workstation");
        let managed = selection == "devbox managed";
        let personal_host = personal && (devbox || workstation);
        Self {
            _temp: temp,
            home,
            source: Path::new("../../chezmoi").canonicalize().unwrap(),
            data: json!({"temporarySource":false,"profile":{
                "personal":personal,"devbox":devbox,"workstation":workstation,"managed":managed,
                "personalHost":personal_host,"tailscale":personal_host || (devbox && !managed),"agent":selection=="agent"
            }}),
        }
    }

    fn chezmoi(&self, action: &str, target: Option<&str>) -> Output {
        let root = self.home.parent().unwrap();
        let mut cmd = Command::new("chezmoi");
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &self.home)
            .env("TMPDIR", root.join("tmp"))
            .env("NO_COLOR", "1")
            .env("GIT_CONFIG_GLOBAL", root.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0");
        for dir in ["CONFIG", "CACHE", "STATE", "DATA"] {
            cmd.env(format!("XDG_{dir}_HOME"), root.join(dir));
        }
        cmd.arg("--source")
            .arg(&self.source)
            .arg("--destination")
            .arg(&self.home)
            .arg("--override-data")
            .arg(self.data.to_string())
            .args(["--no-pager", "--force", action]);
        if let Some(name) = target {
            cmd.arg(self.home.join(name));
        }
        let out = cmd.output().unwrap();
        assert_eq!(self.home.canonicalize().unwrap(), self.home);
        assert_eq!(
            self.home
                .join(".config/dotfiles/profile")
                .symlink_metadata()
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
        out
    }

    fn apply(&self) {
        success(self.chezmoi("apply", None));
    }
    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.home.join(path)).unwrap()
    }
    fn write(&self, path: &str, text: &str) {
        let file = self.home.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, text).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
    }
}

#[test]
fn profile_files_follow_role_platform_and_architecture() {
    for profile in [
        "agent",
        "base",
        "base personal",
        "devbox",
        "devbox managed",
        "devbox personal",
        "workstation",
        "workstation personal",
    ] {
        let f = Fixture::new(profile);
        f.apply();
        let installed = |name: &str| f.home.join(name).symlink_metadata().is_ok();
        if profile == "agent" {
            for name in [".gitconfig", ".agents", ".zshrc"] {
                assert!(!installed(name), "{name}");
            }
            continue;
        }
        let devbox = profile.starts_with("devbox");
        let mise = f.read(".config/mise/config.toml");
        assert!(
            mise.lines()
                .any(|s| s.starts_with("\"github:anomalyco/tear\" = "))
        );
        assert_eq!(
            mise.lines()
                .any(|s| s.starts_with("\"github:anomalyco/opencode\" =")),
            devbox
        );
        let linux = cfg!(target_os = "linux");
        let mac = cfg!(target_os = "macos");
        let workstation = mac && profile.starts_with("workstation");
        assert_eq!(
            mise.lines().any(|s| s.starts_with("grok = ")),
            workstation,
            "{profile}"
        );
        assert_eq!(installed(".local/bin/opencode"), workstation, "{profile}");
        if workstation {
            assert_eq!(
                fs::read_link(f.home.join(".local/bin/opencode")).unwrap(),
                Path::new("/Applications/OpenCode.app/Contents/Resources/opencode-cli")
            );
        }
        for tool in [
            "openclaw/crabbox",
            "putdotio/putio-emulator",
            "putdotio/putio-cli",
        ] {
            assert_eq!(
                mise.contains(&format!("\"github:{tool}\"")),
                linux && cfg!(target_arch = "x86_64") && profile == "devbox personal",
                "{profile} {tool}"
            );
        }
        let desktop = mac && matches!(profile, "devbox personal" | "workstation personal");
        let ghostty = "Library/Application Support/com.mitchellh.ghostty/config";
        assert_eq!(
            installed(ghostty),
            mac && (devbox || profile.starts_with("workstation"))
        );
        if installed(ghostty) {
            let font = if desktop {
                "OpenMono Nerd"
            } else {
                "Berkeley Mono Variable"
            };
            assert!(f.read(ghostty).contains(&format!(
                "font-family = {font}\nfont-family = Menlo\nfont-size = 16"
            )));
        }
        let agent = "Library/LaunchAgents/local.dotfiles.opencode.plist";
        assert_eq!(installed(agent), desktop);
        if desktop {
            let suffix = if devbox { ".devbox" } else { "" };
            assert!(
                f.read(agent)
                    .contains(&format!("<string>local.dotfiles.opencode{suffix}</string>"))
            );
            if devbox {
                assert!(f.read(agent).contains(&format!("{}/.local/share/mise/installs/github-anomalyco-opencode/global/opencode</string>", f.home.display())));
            }
        }
        assert_eq!(
            installed(".config/systemd/user/dotfiles-opencode.service"),
            linux && matches!(profile, "devbox" | "devbox personal")
        );
        for unit in ["service", "timer"] {
            assert_eq!(
                installed(&format!(
                    ".config/systemd/user/dotfiles-software-update.{unit}"
                )),
                linux && profile != "devbox managed"
            );
        }
    }
}

fn references(dir: &Path, needle: &str) -> bool {
    fs::read_dir(dir).unwrap().any(|item| {
        let item = item.unwrap();
        let kind = item.file_type().unwrap();
        if kind.is_dir() {
            references(&item.path(), needle)
        } else {
            kind.is_file()
                && String::from_utf8_lossy(&fs::read(item.path()).unwrap()).contains(needle)
        }
    })
}

#[test]
fn temporary_source_leaves_no_checkout_references() {
    let checkout = tempfile::tempdir().unwrap();
    let path = checkout.path().canonicalize().unwrap();
    let source = path.join("chezmoi");
    success(
        Command::new("cp")
            .args(["-R", "../../chezmoi"])
            .arg(&source)
            .output()
            .unwrap(),
    );
    let mut persistent = Fixture::new("devbox");
    persistent.source = source.clone();
    persistent.apply();
    assert!(references(&persistent.home, path.to_str().unwrap()));
    let mut scoped = Fixture::new("devbox");
    scoped.source = source;
    scoped.data["temporarySource"] = json!(true);
    scoped.apply();
    checkout.close().unwrap();
    assert!(!references(&scoped.home, path.to_str().unwrap()));
}

#[test]
fn platform_mise_tools_are_pinned_and_select_the_right_archive() {
    for (os, arch, supported) in [
        ("darwin", "amd64", false),
        ("darwin", "arm64", true),
        ("linux", "amd64", true),
        ("linux", "arm64", true),
    ] {
        let mut f = Fixture::new("base");
        f.data["chezmoi"] = json!({"os":os,"arch":arch});
        let text = success(f.chezmoi("cat", Some(".config/mise/config.toml")));
        assert_eq!(text.lines().filter(|l| *l == "[tools]").count(), 1);
        let config: toml::Table = toml::from_str(&text).unwrap();
        let tools = config["tools"].as_table().unwrap();
        let owner = include_str!("../../../LICENSE")
            .lines()
            .find_map(|line| line.strip_prefix("Copyright (c) 2026 "))
            .unwrap();
        let recall = format!("github:{owner}/recall");
        for (key, expected) in [
            ("github:anomalyco/blood", supported),
            (recall.as_str(), supported),
            ("github:anomalyco/tear", true),
        ] {
            assert_eq!(tools.contains_key(key), expected, "{os} {arch}: {key}");
            if expected {
                let version = tools[key].as_str().unwrap();
                assert_eq!(version.split('.').count(), 3);
                assert!(
                    version
                        .split('.')
                        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                );
            }
        }
        let claude = &tools["github:anthropics/claude-code"];
        assert!(!claude["version"].as_str().unwrap().is_empty());
        assert!(
            claude["matching_regex"]
                .as_str()
                .unwrap()
                .starts_with(&format!("^claude-{os}-"))
        );
    }
}

fn zsh(home: &Path) -> Command {
    let mut cmd = Command::new("/bin/zsh");
    cmd.env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .current_dir(home);
    cmd
}

#[test]
fn local_overlay_is_private_and_only_sourced_from_regular_readable_paths() {
    let f = Fixture::new("workstation");
    let dir = f.home.join(".config/dotfiles");
    fs::create_dir_all(&dir).unwrap();
    success(f.chezmoi("apply", Some(".zshenv")));
    let ignored = |path: &str| {
        assert!(
            Command::new("git")
                .args(["-C", "../..", "check-ignore", "-q", path])
                .status()
                .unwrap()
                .success(),
            "{path}"
        )
    };
    let overlay = ".config/dotfiles/zshenv.local";
    ignored(overlay);
    for config in ["dot_config", "private_dot_config"] {
        for folder in ["dotfiles", "private_dotfiles"] {
            for file in [
                "zshenv.local",
                "private_zshenv.local",
                "zshenv.local.tmpl",
                "private_zshenv.local.tmpl",
            ] {
                ignored(&format!("chezmoi/{config}/{folder}/{file}"));
            }
        }
    }
    let run = |script: &str| {
        success(zsh(&f.home).args(["-ec", script]).output().unwrap());
    };
    let absent = r#"[[ -z ${DOTFILES_ZSHENV_LOCAL+x} ]]"#;
    run(
        r#"[[ $LANG == en_US.UTF-8 ]]; [[ -z ${DOTFILES_ZSHENV_LOCAL+x} ]]; [[ -z ${HOMEBREW_NO_AUTO_UPDATE+x} ]]"#,
    );
    f.write(".config/dotfiles/devbox.env", "");
    run(r#"[[ -z ${AGENT_CLI_CREDENTIAL_STORE+x} ]]; [[ $HOMEBREW_NO_AUTO_UPDATE == 1 ]]"#);
    let local = "export DOTFILES_ZSHENV_LOCAL=from-local\nexport LANG=overlay-wins\n";
    f.write(overlay, local);
    run("[[ $DOTFILES_ZSHENV_LOCAL == from-local ]]; [[ $LANG == overlay-wins ]]");
    let file = f.home.join(overlay);
    let external = f.home.join("external");
    fs::rename(&file, &external).unwrap();
    symlink(&external, &file).unwrap();
    run(absent);
    fs::remove_file(&file).unwrap();
    fs::rename(&external, &file).unwrap();
    if !rustix::process::getuid().is_root() {
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        run(absent);
    }
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    run(absent);
    fs::remove_dir(&file).unwrap();
    f.write(overlay, local);
    fs::rename(&dir, &external).unwrap();
    symlink(&external, &dir).unwrap();
    run(absent);
}

#[test]
fn shell_block_repair_is_stable_and_rejects_truncated_or_mismatched_blocks() {
    let f = Fixture::new("workstation");
    let block =
        "# >>> fixture tool (managed) >>>\nexport FIXTURE_TOOL=1\n# <<< fixture tool (managed) <<<";
    for name in [".zshenv", ".zshrc"] {
        let managed = success(f.chezmoi("cat", Some(name)));
        let unchanged = |expected: &str| {
            assert_eq!(success(f.chezmoi("diff", Some(name))), "");
            assert_eq!(f.read(name), expected);
        };
        fs::write(f.home.join(name), &managed).unwrap();
        unchanged(&managed);
        f.write(name,&format!("stale\n# >>> conda initialize >>>\nconda\n# <<< conda initialize <<<\n\n{block}\nstale\n"));
        success(f.chezmoi("apply", Some(name)));
        unchanged(&format!("{managed}\n{block}\n"));
        for end in ["export FIXTURE_TOOL=1", "# <<< other tool (managed) <<<"] {
            let bad = format!("{managed}# >>> fixture tool (managed) >>>\n{end}\n");
            f.write(name, &bad);
            assert!(!f.chezmoi("apply", Some(name)).status.success());
            assert_eq!(f.read(name), bad);
        }
    }
    f.write(".zshenv", &format!("stale\n\n{block}\n"));
    success(f.chezmoi("apply", Some(".zshenv")));
    success(
        zsh(&f.home)
            .args(["-ec", "[[ $FIXTURE_TOOL == 1 ]]"])
            .output()
            .unwrap(),
    );
}

#[test]
fn login_prompt_activation_android_and_updater_warning() {
    let f = Fixture::new("devbox personal");
    f.write(".config/dotfiles/devbox.env", "");
    symlink(f.source.join("dot_zprofile"), f.home.join(".zprofile")).unwrap();
    f.write("rendered", &success(f.chezmoi("cat", Some(".zshrc"))));
    for path in [
        ".local/bin",
        "Library/Android/sdk/platform-tools",
        "Library/Android/sdk/emulator",
        "Library/Android/sdk/cmdline-tools/latest/bin",
        "repo",
    ] {
        fs::create_dir_all(f.home.join(path)).unwrap();
    }
    for path in ["fake-tools/mise", ".local/share/mise/shims/mise"] {
        f.write(
            path,
            "#!/bin/sh\n[ \"$1\" = activate ] && echo \"$*\" >> \"$HOME/activate\"\nexit 0\n",
        );
        fs::set_permissions(f.home.join(path), fs::Permissions::from_mode(0o755)).unwrap();
    }
    success(
        Command::new("git")
            .current_dir(f.home.join("repo"))
            .args(["init", "-q", "-b", "demo"])
            .output()
            .unwrap(),
    );
    let inherited = format!(
        "{0}/fake-tools:/opt/homebrew/bin:/usr/bin:/bin:{0}/.local/share/mise/shims",
        f.home.display()
    );
    let check = |cmd: &mut Command, flags: &str, code: &str| {
        let out = cmd
            .args([flags, code, "zsh"])
            .arg(f.home.join("rendered"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{code}: {out:?}");
    };
    let shell = || zsh(&f.home);
    check(
        &mut shell(),
        "-dlc",
        r#"(( ${path[(Ie)$HOME/.local/bin]} > 0 ))"#,
    );
    check(
        shell().env("PATH", &inherited),
        "-dlc",
        r#"shims="$HOME/.local/share/mise/shims"; (( ${path[(Ie)$shims]} == 1 && ${path[(Ie)/opt/homebrew/bin]} > 1 ))"#,
    );
    check(
        shell()
            .env("SSH_CONNECTION", "test")
            .env("TERM", "xterm-256color"),
        "-dfc",
        r#"source "$1" 2>/dev/null; [[ -o promptsubst ]] && cd "$HOME/repo" && helper="$(devbox_git_prompt_info)" && [[ "$helper" == *demo* ]] && rendered="$(print -P -- "$PROMPT")" && [[ "$rendered" == *demo* && "$rendered" != *"\$(devbox_git_prompt_info)"* ]]"#,
    );
    check(
        shell().env("TERM", "xterm-ghostty"),
        "-dfc",
        r#"source "$1" 2>/dev/null; [[ $COLORTERM == truecolor ]]"#,
    );
    check(
        &mut shell(),
        "-dfc",
        r#"source "$1" 2>/dev/null; expected="$HOME/Library/Android/sdk"; [[ $ANDROID_HOME == "$expected" && $path[1] == "$expected/platform-tools" && $path[2] == "$expected/emulator" && $path[3] == "$expected/cmdline-tools/latest/bin" && -z ${ANDROID_SDK_ROOT:-} ]]"#,
    );
    check(
        shell().env("PATH", &inherited),
        "-dfc",
        r#"source "$1" 2>/dev/null; shims=${path[(Ie)$HOME/.local/share/mise/shims]}; brew=${path[(Ie)/opt/homebrew/bin]}; (( shims > 0 && (brew == 0 || shims < brew) ))"#,
    );
    f.write("activate", "");
    check(
        shell().env("PATH", &inherited),
        "-dfic",
        r#"source "$1" 2>/dev/null; [[ "$(<"$HOME/activate")" == "activate zsh --shims" ]]"#,
    );
    f.write("activate", "");
    let mut child = shell()
        .env("PATH", &inherited)
        .arg("-dfi")
        .stdout(Stdio::piped())
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"source \"$HOME/rendered\" 2>/dev/null\nexit\n")
        .unwrap();
    success(child.wait_with_output().unwrap());
    assert_eq!(f.read("activate").trim(), "activate zsh");
    let receipt = ".local/state/dotfiles/updates/software-update.json";
    f.write(receipt, "{}");
    let warns = || {
        let out = shell()
            .args(["-dfc", r#"source "$HOME/rendered""#])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("no software update")
    };
    assert!(!warns());
    fs::File::open(f.home.join(receipt))
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
    assert!(warns());
    f.write(".local/state/dotfiles/updates/software-update.disabled", "");
    assert!(!warns());
}

const SETTINGS: &str = ".claude/settings.json";
fn defaults() -> Value {
    json!({
        "model":"claude-opus-5-6[1m]", "modelSettings":{"claude-opus-5-6":{"effortLevel":"medium"}},
        "effortLevel":"medium", "outputStyle":"Concise", "tui":"fullscreen", "viewMode":"focus",
        "showTurnDuration":false,"awaySummaryEnabled":false,"spinnerTipsEnabled":false,
        "syncClaudeAiPlugins":false,"autoMemoryEnabled":false,"autoMemoryDirectory":"~/.claude/memory",
        "attribution":{"sessionUrl":false},"permissions":{"defaultMode":"auto"},
        "env":{
            "CLAUDE_CODE_ATTRIBUTION_HEADER":"0", "CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY":"1",
            "CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS":"1", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC":"1",
            "CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL":"1", "DISABLE_ERROR_REPORTING":"1",
            "DISABLE_FEEDBACK_COMMAND":"1"
        }
    })
}

fn settings(f: &Fixture) -> Value {
    f.apply();
    assert_eq!(
        f.home
            .join(SETTINGS)
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    serde_json::from_str(&f.read(SETTINGS)).unwrap()
}

#[test]
fn missing_settings_receive_all_defaults() {
    assert_eq!(settings(&Fixture::new("workstation")), defaults());
}

#[test]
fn invalid_settings_stop_apply_without_overwriting_the_original() {
    let f = Fixture::new("workstation");
    let invalid = r#"{"env":"#;
    f.write(SETTINGS, invalid);
    let out = f.chezmoi("apply", None);
    assert!(!out.status.success());
    let error = String::from_utf8(out.stderr).unwrap().to_lowercase();
    assert!(
        ["fromjson", "invalid character", "unexpected end"]
            .iter()
            .any(|message| error.contains(message)),
        "{error}"
    );
    assert_eq!(f.read(SETTINGS), invalid);
}

#[test]
fn permissions_are_repaired_without_losing_settings_or_rewriting_equivalent_json() {
    let f = Fixture::new("workstation");
    let file = f.home.join(SETTINGS);
    let local = json!({"theme":"dark","cleanupPeriodDays":30,"permissions":{"allow":["Read"]},
        "syncClaudeAiPlugins":true,"env":{"KEEP":"yes","CLAUDE_CODE_DISABLE_1M_CONTEXT":"1","ENABLE_CLAUDEAI_MCP_SERVERS":"false"}});
    f.write(SETTINGS, &serde_json::to_string_pretty(&local).unwrap());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let mut expected = defaults();
    for key in ["theme", "cleanupPeriodDays"] {
        expected[key] = local[key].clone();
    }
    expected["permissions"]["allow"] = json!(["Read"]);
    expected["env"]
        .as_object_mut()
        .unwrap()
        .extend(local["env"].as_object().unwrap().clone());
    assert_eq!(settings(&f), expected);
    let reversed = expected
        .as_object()
        .unwrap()
        .iter()
        .rev()
        .map(|(key, value)| format!("\"{key}\":{value}"))
        .collect::<Vec<_>>()
        .join(",");
    for bytes in [f.read(SETTINGS), format!("{{{reversed}}}\n")] {
        f.write(SETTINGS, &bytes);
        fs::File::open(&file)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
        let before = file.metadata().unwrap().modified().unwrap();
        assert_eq!(settings(&f), expected);
        assert_eq!(f.read(SETTINGS), bytes);
        assert_eq!(file.metadata().unwrap().modified().unwrap(), before);
    }
}

#[test]
fn effort_changes_only_for_selected_model() {
    let f = Fixture::new("workstation");
    let mut models = json!({"claude-opus-5-6":{"effortLevel":"high","maxEffortLevel":"xhigh"},"claude-opus-5-5":{"effortLevel":"low"},"claude-sonnet-5":{"effortLevel":"low"}});
    f.write(SETTINGS, &json!({"modelSettings":models}).to_string());
    models["claude-opus-5-6"]["effortLevel"] = json!("medium");
    let mut expected = defaults();
    expected["modelSettings"] = models;
    assert_eq!(settings(&f), expected);
}

#[test]
fn only_enabled_marketplace_plugins_disable_inline_duplicates() {
    let f = Fixture::new("workstation");
    let mut plugins = json!({"kit@kit":true,"other@other":false,"kept@inline":true});
    f.write(SETTINGS, &json!({"enabledPlugins":plugins}).to_string());
    plugins["kit@inline"] = json!(false);
    let mut expected = defaults();
    expected["enabledPlugins"] = plugins;
    assert_eq!(settings(&f), expected);
}

#[test]
fn personal_profiles_disable_claudeai_mcp_and_preserve_local_environment() {
    for (profile, personal) in [
        ("workstation personal", true),
        ("workstation", false),
        ("base personal", true),
    ] {
        let f = Fixture::new(profile);
        f.write(SETTINGS, r#"{"env":{"KEEP":"yes"}}"#);
        let mut expected = defaults();
        expected["env"]["KEEP"] = json!("yes");
        if personal {
            expected["env"]["ENABLE_CLAUDEAI_MCP_SERVERS"] = json!("false");
        }
        assert_eq!(settings(&f), expected, "{profile}");
    }
}

fn source_fixture() -> (Fixture, PathBuf, PathBuf) {
    let f = Fixture::new("base");
    let source = f.home.join("agent source");
    let target = source.join("settings/claude-settings.json");
    let link = f.home.join(".config/dotfiles/claude-settings.json");
    f.write(
        ".config/dotfiles/agent-source",
        &format!("{}\n", source.display()),
    );
    f.write(
        "agent source/settings/claude-settings.json",
        r#"{"model":"local-model","env":{"LOCAL":"1"}}"#,
    );
    (f, target, link)
}

fn apply_source(f: &Fixture) -> std::io::Result<()> {
    let mut tx =
        dotfiles::Transaction::begin(&f.home, &["plan", "apply", "base"].map(String::from))?;
    tx.prepare_fragments()?;
    tx.apply_managed(&f.source, false)?;
    tx.finish()
}

#[test]
fn stored_source_links_before_render_and_retires_missing_targets() {
    let (f, target, link) = source_fixture();
    apply_source(&f).unwrap();
    assert_eq!(fs::read_link(&link).unwrap(), target);
    let settings: Value = serde_json::from_str(&f.read(SETTINGS)).unwrap();
    assert_eq!(settings["model"], "local-model");
    assert_eq!(settings["env"]["LOCAL"], "1");
    assert_eq!(settings["env"]["DISABLE_ERROR_REPORTING"], "1");
    fs::remove_file(target).unwrap();
    apply_source(&f).unwrap();
    assert_eq!(
        link.symlink_metadata().unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
}

#[test]
fn stored_source_never_replaces_a_handwritten_fragment() {
    let (f, _, link) = source_fixture();
    f.write(".config/dotfiles/claude-settings.json", "{}");
    let error = apply_source(&f).unwrap_err().to_string();
    assert!(
        error.contains("refusing to replace local file") && error.contains("claude-settings.json"),
        "{error}"
    );
    assert!(link.symlink_metadata().unwrap().is_file());
    assert_eq!(fs::read(link).unwrap(), b"{}");
}

#[test]
fn devbox_saves_selection_and_renders_git_sections() {
    let f = Fixture::new("devbox");
    let mut tx =
        dotfiles::Transaction::begin(&f.home, &["plan", "apply", "devbox"].map(String::from))
            .unwrap();
    tx.prepare_fragments().unwrap();
    tx.apply_managed(&f.source, false).unwrap();
    tx.finish().unwrap();
    assert_eq!(f.read(".config/dotfiles/profile").trim(), "devbox");
    let config = f.read(".gitconfig");
    for section in ["[core]", "[gpg]", "[include]"] {
        assert!(config.lines().any(|line| line == section), "{section}");
    }
}
