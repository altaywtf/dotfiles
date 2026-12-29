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
