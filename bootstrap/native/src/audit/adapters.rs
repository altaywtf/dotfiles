use super::*;
use serde_json::{Value, json};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command;

// Each fake PATH and HOME lives in its own test process. Never mutate the test runner environment.
#[test]
fn child() {
    let Some(args) = variable("AUDIT_FIXTURE_ARGS") else {
        return;
    };
    let args: Vec<String> = serde_json::from_str(&args).unwrap();
    let dir = env::current_dir().unwrap();
    let home = dir.join("home");
    assert_eq!(env::var_os("PATH").unwrap(), dir.join("bin").as_os_str());
    assert_eq!(env::var_os("HOME").unwrap(), home.as_os_str());
    assert!(dir.join("calls").is_file());
    let ctx = Context {
        home: &home,
        repo: &dir.join("repo"),
        system: &dir.join("system"),
        root: dir.join("root").exists(),
    };
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = match handle(&ctx, &args, &mut out, &mut err) {
        Ok(code) => code,
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => 2,
        Err(e) => panic!("{e}"),
    };
    fs::write("out", out).unwrap();
    fs::write("err", err).unwrap();
    fs::write("code", code.to_string()).unwrap();
}
struct Fixture(tempfile::TempDir);
impl Fixture {
    fn new() -> Self {
        let f = Self(tempfile::tempdir().unwrap());
        for dir in ["repo/.git", "home", "bin", "tmp", "system"] {
            fs::create_dir_all(f.path(dir)).unwrap();
        }
        f.write(
            "repo/audit/secrets/trufflehog-allowlist.json",
            r#"{"version":1,"findings":[]}"#,
        );
        f.write(
            "repo/audit/secrets/gitleaks-policy.json",
            include_str!("../../../../audit/secrets/gitleaks-policy.json"),
        );
        f.tool("gitleaks", "echo hidden; echo hidden >&2");
        f.tool("trufflehog", "echo hidden >&2");
        f
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().canonicalize().unwrap().join(name)
    }
    fn write(&self, name: &str, data: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
        self.mode(name, 0o600);
    }
    fn mode(&self, name: &str, mode: u32) {
        fs::set_permissions(self.path(name), fs::Permissions::from_mode(mode)).unwrap();
    }
    fn tool(&self, name: &str, script: &str) {
        let file = format!("bin/{name}");
        self.write(
            &file,
            &format!("#!/bin/sh\necho '{name}' \"$@\" >> calls\n{script}\n"),
        );
        self.mode(&file, 0o755);
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap()
    }
    fn run(&self, args: &[&str], code: u8) -> (String, String) {
        self.write("calls", "");
        let result = Command::new(env::current_exe().unwrap())
            .env_clear()
            .current_dir(self.path(""))
            .env("HOME", self.path("home"))
            .env("USER", "fixture")
            .env("PATH", self.path("bin"))
            .env("TMPDIR", self.path("tmp"))
            .env("AUDIT_FIXTURE_ARGS", json!(args).to_string())
            .args(["--exact", "audit::adapters::child"])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        let out = self.read("out");
        let err = self.read("err");
        assert!(!out.contains("hidden") && !err.contains("hidden"));
        assert_eq!(self.read("code"), code.to_string(), "{out} {err}");
        if self.path("tmp").is_dir() {
            assert_eq!(fs::read_dir(self.path("tmp")).unwrap().count(), 0);
        }
        (out, err)
    }
    fn json(&self, args: &[&str], code: u8) -> Value {
        let (out, err) = self.run(&[args, &["--json"]].concat(), code);
        assert_eq!(err, "");
        assert_eq!(out.lines().count(), 1);
        serde_json::from_str(&out).unwrap()
    }
}
const LYNIS: &str = r#"echo hidden >&2
printf 'lynis_version=3.1.4\nhardening_index=72\nlynis_tests_done=191\nwarning[]=AUTH-9262|hidden|\nsuggestion[]=BOOT-5122|hidden|\n' > "$6"
echo hidden > "$8""#;
#[test]
fn host_summary_and_private_artifacts() {
    let f = Fixture::new();
    f.tool("lynis", LYNIS);
    let result = f.json(
        &[
            "host",
            "--min-hardening-index",
            "70",
            "--keep-artifacts",
            "kept",
        ],
        0,
    );
    assert_eq!(
        result,
        json!({"audit":"host-security","status":"warn","failed":0,"warnings":2,"lynis_version":"3.1.4","hardening_index":72,"tests_performed":191,"lynis_warnings":1,"lynis_suggestions":1,"privileged":false})
    );
    assert_eq!(f.read("kept/lynis.log"), "hidden\n");
    for path in ["kept", "kept/lynis.log", "kept/lynis-report.dat"] {
        assert_eq!(
            f.path(path).metadata().unwrap().permissions().mode() & 0o077,
            0
        );
    }
    f.write("kept/lynis-report.dat", "preserve");
    f.json(&["host", "--keep-artifacts", "kept"], 1);
    assert_eq!(f.read("kept/lynis-report.dat"), "preserve");
    f.run(&["host", "--min-hardening-index=73"], 1);
    f.run(&["host", "--min-hardening-index", "nope"], 2);
    assert_eq!(f.read("calls"), "");
}
#[test]
fn privileged_preflight() {
    let f = Fixture::new();
    f.tool("sudo", "exit 1");
    let result = f.json(&["host", "--allow-sudo-prompt"], 1);
    assert_eq!(result["failed"], 1);
    assert_eq!(result["privileged"], false);
    assert_eq!(f.read("calls"), "");
    f.tool("lynis", "exit 1");
    f.json(&["host", "--allow-sudo-prompt"], 1);
    assert_eq!(f.read("calls"), "lynis --version\n");
    f.tool("lynis", "exit 0");
    f.tool("sudo", &format!("shift\n{LYNIS}"));
    assert_eq!(
        f.json(&["host", "--allow-sudo-prompt"], 0)["privileged"],
        true
    );
    assert!(
        f.read("calls")
            .starts_with("lynis --version\nsudo lynis audit system")
    );
}
#[test]
fn invalid_lynis() {
    let f = Fixture::new();
    for script in [
        "exit 0".into(),
        LYNIS.replace("72", "NaN"),
        LYNIS.replace("3.1.4", "hidden"),
        format!("{LYNIS}\nexit 2"),
    ] {
        f.tool("lynis", &script);
        let result = f.json(&["host"], 1);
        assert_eq!(result["failed"], 1);
        if script == "exit 0" {
            assert_eq!(result["warnings"], 1);
        }
    }
}
#[test]
fn compliance_check_only() {
    let f = Fixture::new();
    let artifact = "800-53r5_moderate_macos_26.0";
    let script =
        format!("home/projects/security/macos_security/build/{artifact}/{artifact}_compliance.sh");
    f.write("home/projects/security/macos_security/.git", "");
    f.write(&script, "exit 1");
    f.mode(&script, 0o755);
    f.write("root", "");
    f.tool("sw_vers", "echo 26.6");
    f.tool("zsh", "echo hidden");
    assert_eq!(
        f.json(&["repo"], 0),
        json!({"audit":"repo-security","status":"pass","failed":0,"warnings":0,"mscp":"enabled"})
    );
    let calls = f.read("calls");
    assert!(calls.contains(&format!("zsh {} --check\n", f.path(&script).display())));
    assert!(calls.contains("--log-opts=HEAD --branches --remotes --tags"));
    assert!(!calls.contains("--fix"));
    fs::remove_file(f.path("root")).unwrap();
    f.tool("sudo", "exit 0");
    f.json(&["repo"], 0);
    assert!(f.read("calls").contains("sudo -n true\nsudo -n zsh "));
    f.json(&["repo", "--allow-sudo-prompt"], 0);
    assert!(f.read("calls").contains("sudo zsh "));
    assert_eq!(f.json(&["repo", "--skip-mscp"], 0)["mscp"], "skipped");
    assert!(!f.read("calls").contains("sudo"));
}
#[test]
fn repo_failures_and_absent_tools() {
    let f = Fixture::new();
    let args = ["repo", "--skip-mscp"];
    for script in ["echo hidden", "echo hidden >&2; exit 183", "exit 1"] {
        f.tool("trufflehog", script);
        assert_eq!(f.json(&args, 1)["failed"], 1);
        f.run(&args, 1);
    }
    f.tool("gitleaks", "exit 1");
    assert_eq!(f.json(&args, 1)["failed"], 2);
    for name in ["gitleaks", "trufflehog"] {
        fs::remove_file(f.path(&format!("bin/{name}"))).unwrap();
    }
    assert_eq!(f.json(&args, 0)["warnings"], 2);
}
#[test]
fn linked_worktree() {
    let f = Fixture::new();
    fs::rename(f.path("repo"), f.path("main")).unwrap();
    fs::remove_dir(f.path("main/.git")).unwrap();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .env_clear()
                .env("HOME", f.path("home"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .current_dir(f.path("main"))
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };
    git(&["init", "-q"]);
    f.write("main/.gitignore", "node_modules/\n");
    f.write("main/tracked.ts", "");
    f.write("main/removed.ts", "");
    git(&["add", "."]);
    git(&[
        "-c",
        "user.name=fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "-qm",
        "fixture",
    ]);
    git(&["worktree", "add", "-q", "../repo"]);
    f.write("repo/untracked.ts", "");
    f.write("repo/node_modules/dependency/tests/fixture.ts", "");
    fs::remove_file(f.path("repo/removed.ts")).unwrap();
    symlink("/usr/bin/git", f.path("bin/git")).unwrap();
    assert_eq!(f.json(&["repo", "--skip-mscp"], 0)["failed"], 0);
    let calls = f.read("calls");
    let mut scans = calls
        .lines()
        .filter_map(|s| s.strip_prefix("trufflehog filesystem "));
    let scan = scans.next().unwrap();
    assert!(scans.next().is_none());
    let mut paths = scan
        .split_whitespace()
        .filter(|s| !s.starts_with("--"))
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    paths.sort();
    assert_eq!(
        paths,
        [
            ".gitignore",
            "audit/secrets/gitleaks-policy.json",
            "audit/secrets/trufflehog-allowlist.json",
            "tracked.ts",
            "untracked.ts"
        ]
        .map(|p| f.path("repo").join(p))
    );
}
#[test]
fn bad_git_paths() {
    let f = Fixture::new();
    fs::remove_dir(f.path("repo/.git")).unwrap();
    f.write("main/.git", "");
    for path in [r"\377", "../outside", "/outside"] {
        f.tool("git",&format!(r#"if [ "$3" = worktree ]; then printf 'worktree %s/main\000' "$PWD"; else printf '{path}\000'; fi"#));
        assert_eq!(f.json(&["repo", "--skip-mscp"], 1)["failed"], 1);
        assert!(!f.read("calls").contains("filesystem"));
    }
}

const LOCAL: &str = r#"[ "$1" = --version ] && exit 0
[ "$1" = dir ] && [ "$2" = --follow-symlinks ] && [ "$3" = --redact ] && [ "$5" = 183 ] || exit 9
while [ "$1" != --report-path ]; do [ "$#" -gt 0 ] || exit 9; shift; done
report=$2
stage=$3
[ -L "$stage/home/.zshrc" ] && [ ! -e "$stage/home/.npmrc" ] && [ ! -e "$stage/home/.DS_Store" ] || exit 9
echo hidden >&2
"#;
impl Fixture {
    fn local() -> Self {
        let f = Self::new();
        f.write("home/.config/dotfiles/profile", "devbox\n");
        f.write(
            "home/.config/dotfiles/devbox.env",
            "DEVBOX_USER='fixture'\n",
        );
        f.write("home/.gitconfig.local", "");
        f.write("home/.ssh/config.local", "");
        f.write("home/.zshrc", "");
        f.write(
            "home/.npmrc",
            "//registry.example.test/:_authToken=fixture\n",
        );
        f.write("home/.DS_Store", "");
        f.write("home/projects/fixture/repo/file", "");
        f.write(
            "home/.codex/config.toml",
            &format!(
                "[projects.\"{}\"]\ntrust_level = 'trusted'\n",
                f.path("home/projects/fixture/repo").display()
            ),
        );
        for path in ["home/.codex", "home/projects", "home/projects/fixture"] {
            f.mode(path, 0o700);
        }
        f.tool("git",r#"[ "$1" = config ] && [ "$2" = --file ] && [ "$4" = --includes ] && [ "$5" = --get ] || exit 2
case $6 in user.name|user.email|user.signingkey) echo hidden;; commit.gpgsign) echo true;; *) exit 1;; esac"#);
        f.tool("gh", "echo \"Token scopes: 'repo'\" >&2");
        f.tool("ssh", "echo 'successfully authenticated' >&2; exit 1");
        f.tool(
            "tailscale",
            r#"if [ "$2" = --json ]; then echo '{"Self":{"DNSName":"fixture.tail.example."}}'; fi"#,
        );
        f.tool("dig", "echo 100.64.0.1");
        f.tool("dscacheutil", "echo ip_address: 100.64.0.1");
        f.write(
            "system/usr/libexec/ApplicationFirewall/socketfilterfw",
            "#!/bin/sh\necho 'State = 1'\n",
        );
        f.mode(
            "system/usr/libexec/ApplicationFirewall/socketfilterfw",
            0o755,
        );
        f.tool("gitleaks", &format!("{LOCAL}echo '[]' > \"$report\""));
        f
    }
}
#[test]
fn clean_workstation() {
    let f = Fixture::local();
    let result = f.json(&["workstation"], 0);
    assert_eq!(
        result,
        json!({"audit":"workstation-security","status":"pass","failed":0,"warnings":0,"secret_scan_count":3,"secret_scan_finding_count":0,"secret_scan_rules":{},"secret_scan_severities":{}})
    );
    assert!(f.read("calls").contains("trufflehog filesystem --no-update --no-color --results=verified --fail --force-skip-binaries --force-skip-archives --max-symlink-depth=1"));
}
#[test]
fn clean_devbox_and_network_ownership() {
    let f = Fixture::local();
    for (profile, network) in [
        ("devbox", true),
        ("devbox personal", true),
        ("devbox managed", false),
    ] {
        f.write("home/.config/dotfiles/profile", profile);
        let result = f.json(&["devbox"], 0);
        assert_eq!(result["status"], "pass");
        assert_eq!(result["user"], "fixture");
        assert_eq!(result["devbox_user"], "fixture");
        assert_eq!(f.read("calls").contains("tailscale status --json"), network);
        assert_eq!(
            f.read("calls")
                .contains("dig +time=2 +tries=1 +short @100.100.100.100 fixture.tail.example A"),
            network
        );
    }
    f.write("home/.config/dotfiles/profile", "invalid");
    f.run(&["devbox"], 3);
    assert_eq!(f.read("calls"), "");
}
#[test]
fn devbox_failures() {
    let f = Fixture::local();
    f.write(
        "home/.codex/config.toml",
        &format!("[projects.\"{}\"]", f.path("other/repo").display()),
    );
    assert_eq!(f.json(&["devbox"], 1)["failed"], 1);
    f.tool("git", "exit 1");
    assert_eq!(f.json(&["devbox"], 1)["failed"], 5);
    f.write("home/.docker/config.json", r#"{"auth":"hidden"}"#);
    let result = f.json(&["devbox"], 1);
    assert_eq!(result["failed"], 6);
    assert_eq!(result["secret_scan_count"], 5);
}
#[test]
fn magicdns_invalid_status() {
    let f = Fixture::local();
    for script in [
        "exit 1",
        "echo hidden",
        r#"echo '{"Self":{"DNSName":"-bad.example"}}'"#,
    ] {
        f.tool(
            "tailscale",
            &format!("if [ \"$2\" = --json ]; then {script}; fi"),
        );
        assert_eq!(f.json(&["devbox"], 1)["failed"], 1);
        assert!(!f.read("calls").contains("dig "));
    }
}
#[test]
fn local_scanner_status_and_cleanup() {
    let f = Fixture::local();
    let finding = r#"printf '[{"RuleID":"generic-api-key","File":"%s/home/.zshrc","Secret":"hidden"}]' "$stage" > "$report""#;
    f.tool("gitleaks", &format!("{LOCAL}{finding}\nexit 183"));
    let result = f.json(&["workstation"], 0);
    assert_eq!(result["warnings"], 1);
    assert_eq!(result["secret_scan_rules"]["generic-api-key"], 1);
    let (_, err) = f.run(&["workstation"], 0);
    assert!(err.contains("finding rule=generic-api-key path=home/.zshrc"));
    for script in [
        "echo hidden",
        "true",
        "echo '{}'",
        "echo '[null]'",
        "echo '[]'; exit 183",
    ] {
        f.tool("gitleaks", &format!("{LOCAL}({script}) > \"$report\""));
        f.json(&["workstation"], 1);
    }
    for ending in ["exit 1", "kill -KILL $$", "exit 0"] {
        f.tool("gitleaks", &format!("{LOCAL}{finding}\n{ending}"));
        f.json(&["workstation"], 1);
    }
    f.tool("gitleaks", &format!("{LOCAL}echo '[]' > \"$report\""));
    for code in [183, 1] {
        f.tool(
            "trufflehog",
            &format!("if [ \"$1\" = filesystem ]; then echo hidden; exit {code}; fi"),
        );
        assert_eq!(f.json(&["workstation"], 1)["failed"], 1);
    }
    fs::remove_file(f.path("bin/trufflehog")).unwrap();
    assert_eq!(f.json(&["workstation"], 1)["failed"], 1);
}
#[test]
fn unusable_scratch() {
    let f = Fixture::local();
    fs::remove_dir(f.path("tmp")).unwrap();
    f.write("tmp", "");
    let result = f.json(&["workstation"], 1);
    assert_eq!(result["failed"], 1);
}
#[test]
fn log_policy() {
    let f = Fixture::local();
    f.write(
        "home/.config/dotfiles/audit.env",
        "CODEX_LOG_WARN_BYTES=5\nCODEX_LOG_FAIL_BYTES=1000\n",
    );
    f.write(
        "home/.codex/logs-fixture.sqlite-wal",
        "larger than five bytes",
    );
    assert_eq!(f.json(&["workstation"], 0)["warnings"], 1);
    f.tool(
        "gh",
        "echo \"Token scopes: 'repo', 'workflow', 'admin:org'\" >&2",
    );
    f.write(
        "home/.config/dotfiles/audit.env",
        "GH_ACCEPTED_SCOPES='workflow admin:org'\n",
    );
    assert_eq!(f.json(&["workstation"], 0)["warnings"], 0);
}
#[test]
fn npm_and_linked_ssh_modes() {
    let f = Fixture::local();
    f.write("home/.npmrc", "_authToken=hidden");
    f.write("key", "-----BEGIN OPENSSH PRIVATE KEY-----\n");
    f.mode("key", 0o644);
    symlink(f.path("key"), f.path("home/.ssh/id_fixture")).unwrap();
    assert_eq!(f.json(&["workstation"], 1)["failed"], 2);
    for (target, name) in [("missing", "broken"), ("home/.ssh", "cycle")] {
        symlink(f.path(target), f.path("home/.ssh").join(name)).unwrap();
    }
    let (_, err) = f.run(&["workstation"], 1);
    assert!(err.contains("id_fixture mode 644 is group/world accessible"));
    for name in ["broken", "cycle"] {
        assert!(
            err.lines()
                .any(|s| s.contains("coverage skipped:") && s.ends_with(name))
        );
    }
}
#[test]
fn linked_files_and_roots() {
    let f = Fixture::local();
    f.write("external/credentials", "fixture");
    symlink(f.path("external"), f.path("external/cycle")).unwrap();
    symlink(f.path("missing"), f.path("external/broken")).unwrap();
    symlink(f.path("external"), f.path("home/.aws")).unwrap();
    f.tool(
        "gitleaks",
        &format!(
            r#"{LOCAL}
[ "$(/usr/bin/readlink "$stage/home/.aws/credentials")" = "$PWD/external/credentials" ] || exit 8
[ ! -L "$stage/home/.aws/cycle" ] && [ ! -L "$stage/home/.aws/broken" ] || exit 8
echo '[]' > "$report""#
        ),
    );
    let result = f.json(&["workstation"], 0);
    assert_eq!(result["secret_scan_count"], 4);
    let (_, err) = f.run(&["workstation"], 0);
    assert!(err.contains(".aws/cycle") && err.contains(".aws/broken"));
}
#[test]
fn environment_exclusions_tls_and_firewall() {
    let f = Fixture::local();
    for file in [
        ".env",
        ".env.example",
        ".env.scripts.example",
        ".env.sample",
        ".env.template",
        "node_modules/dep/.env",
        "target/.env",
        ".build/.env",
        ".git/.env",
        "1/2/3/4/5/.env",
    ] {
        let path = format!("home/projects/app/{file}");
        f.write(&path, "hidden");
        f.mode(&path, 0o644);
    }
    symlink(f.path("home/.ssh"), f.path("home/projects/app/linked")).unwrap();
    f.write(
        "system/etc/ca-certificates.conf",
        "!mozilla/emSign_ECC_Root_CA_-_G3.crt\nmozilla/Comodo_AAA_Services_root.crt\n",
    );
    f.write(
        "system/etc/ssl/cert.pem",
        "=== /C=IN/CN=emSign ECC Root CA - G3\n",
    );
    let fw = "system/usr/libexec/ApplicationFirewall/socketfilterfw";
    f.write(fw, "#!/bin/sh\necho 'State = 0'");
    f.mode(fw, 0o755);
    let result = f.json(&["workstation"], 1);
    assert_eq!(result["failed"], 2);
    assert_eq!(result["warnings"], 2);
    let (_, err) = f.run(&["workstation"], 1);
    for s in [
        "ca-certificates.conf contains roots",
        "cert.pem contains roots",
        "app/.env mode 644",
        "application firewall is disabled",
    ] {
        assert!(err.contains(s), "{err}");
    }
}
#[test]
fn directory_includes() {
    let f = Fixture::local();
    f.write("home/.config/git/work", "");
    f.write("home/.config/git/identities","[includeIf \"gitdir:~/work/\"]\npath = work\n[includeIf \"gitdir:~/club/\"]\npath = ~/.config/git/club\n");
    f.write("home/.gitconfig","[user]\nname = fixture\nemail = fixture@example.test\nsigningkey = test\n[commit]\ngpgsign = true\n");
    f.tool("git", "exec /usr/bin/git \"$@\"");
    let (_, err) = f.run(&["workstation"], 0);
    assert_eq!(err.lines().count(), 1);
    assert!(
        err.contains("include file is missing:")
            && err.contains("/.config/git/club")
            && !err.contains("/work")
    );
}

#[test]
fn public_handler_usage_and_defaults() {
    assert!(
        run(Path::new("/fixture"), &["--help".into()])
            .unwrap()
            .starts_with("Usage: dotfiles audit")
    );
    for args in [
        vec![],
        vec!["invalid"],
        vec!["repo", "--keep-artifacts"],
        vec!["workstation", "--config", "invalid"],
        vec!["devbox", "--config"],
        vec!["host", "--min-hardening-index", "nope"],
    ] {
        assert_eq!(
            run(
                Path::new("/fixture"),
                &args.into_iter().map(String::from).collect::<Vec<_>>()
            )
            .unwrap_err()
            .0,
            2
        );
    }
}

#[test]
fn devbox_config_and_mode_drift() {
    let f = Fixture::local();
    f.write("other.env", "DEVBOX_USER=other\n");
    f.mode("other.env", 0o644);
    f.write("home/.codex/log/session", "hidden");
    f.mode("home/.codex/log", 0o700);
    f.mode("home/.codex/log/session", 0o644);
    f.write("home/package.json", "{}");
    let result = f.json(&["devbox", "--config", "other.env"], 1);
    assert_eq!(result["failed"], 2);
    assert_eq!(result["warnings"], 2);
    assert_eq!(result["devbox_user"], "other");
    f.write("other.env", "DEVBOX_USER=../hidden\n");
    assert_eq!(
        f.json(&["devbox", "--config", "other.env"], 1)["devbox_user"],
        ""
    );
}

#[test]
fn local_policy_and_scanner_unavailable() {
    let f = Fixture::local();
    f.write("repo/audit/secrets/gitleaks-policy.json", "hidden");
    assert_eq!(f.json(&["workstation"], 1)["failed"], 1);
    fs::remove_file(f.path("bin/gitleaks")).unwrap();
    let (_, err) = f.run(&["workstation"], 1);
    assert!(err.contains("gitleaks is unavailable"));
    assert!(!f.read("calls").contains("trufflehog"));
}

#[test]
fn history_diagnostics_never_include_raw_finding() {
    let f = Fixture::new();
    let loc = json!({"commit":"a".repeat(40),"file":"a.test.ts","line":7});
    let finding = json!({"SourceMetadata":{"Data":{"Git":loc}},"DetectorName":"URI","Verified":true,"Raw":"hidden","Redacted":"hidden"});
    f.tool("trufflehog", &format!("echo '{finding}'"));
    let (_, err) = f.run(&["repo", "--skip-mscp"], 1);
    assert_eq!(
        err,
        "FAILED: trufflehog finding: URI (verified) a.test.ts:7 in aaaaaaaaaaaa\n"
    );
    assert_eq!(f.json(&["repo", "--skip-mscp"], 1)["failed"], 1);
    f.write("repo/audit/secrets/trufflehog-allowlist.json", "hidden");
    f.tool("trufflehog", "exit 0");
    assert_eq!(f.json(&["repo", "--skip-mscp"], 1)["failed"], 1);
}

#[test]
fn repo_formats_preserve_failure_and_streams() {
    let f = Fixture::new();
    f.tool("gitleaks", "echo hidden; echo hidden >&2; exit 1");
    let args = &["repo", "--skip-mscp"];
    let text = f.run(args, 1);
    assert_eq!(text, f.run(&["repo", "--skip-mscp", "--format", "text"], 1));
    assert!(
        text.0
            .ends_with("security audit summary: 1 failed, 0 warnings\n")
    );
    assert_eq!(
        text.1,
        "FAILED: gitleaks reported possible leaks or failed\n"
    );
    let json = f.run(&["repo", "--skip-mscp", "--json"], 1);
    assert_eq!(json, f.run(&["repo", "--format", "json", "--skip-mscp"], 1));
    assert_eq!(json, f.run(&["repo", "--skip-mscp", "--format=json"], 1));
    assert!(json.1.is_empty());
    assert_eq!(json.0.lines().count(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(&json.0).unwrap(),
        json!({
            "audit": "repo-security", "status": "fail", "mscp": "skipped", "failed": 1, "warnings": 0
        })
    );
}

#[test]
fn invalid_format_or_scope_options_do_not_start_commands() {
    let f = Fixture::new();
    for args in [
        &["repo", "--format", "yaml"][..],
        &["host", "--format"],
        &["repo", "--format", "--json"],
        &["workstation", "--json=false"],
        &["devbox", "--allow-sudo-prompt"],
        &["host", "--skip-mscp"],
        &["repo", "--skip-mscp=false"],
    ] {
        let (stdout, _) = f.run(args, 2);
        assert!(stdout.is_empty());
        assert!(f.read("calls").is_empty());
    }
}
