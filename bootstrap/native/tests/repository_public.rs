//! Keep the repository owner name confined to reviewed external coordinates.
use std::fs;
use std::path::Path;
use std::process::Command;

// The transitional TypeScript scanner checks this source too.
const OWNER: &str = concat!("uin", "af");

fn allowed(file: &str, line: &str) -> bool {
    let coordinates: &[&str] = match file {
        "bootstrap/darwin/slopwake.json" => &[
            "github.com/{owner}/slopwake/releases/download/",
            "dev.{owner}.slopwake",
        ],
        "homebrew/Brewfile.personal"
        | "homebrew/Brewfile.personal-workstation"
        | "homebrew/verify/brew-bundle.test.ts" => &["{owner}/tap"],
        "chezmoi/.chezmoitemplates/mise.toml"
        | "chezmoi/private_dot_config/mise/config.toml.tmpl"
        | "docs/software-updates.md" => &["{owner}/recall"],
        "renovate.json" => &[
            "{owner}/recall",
            "{owner}/slopwake",
            "\"github>{owner}/.github:renovate-vite-plus-versions\"",
        ],
        "verify/profiles.test.ts" => &[r"{owner}\/recall"],
        "LICENSE" => &["Copyright (c) 2026 {owner}"],
        "mise.toml" => &["identifier \"dev.{owner}.dotfiles\""],
        ".github/workflows/verify.yml" => &["uses: {owner}/.github/.github/actions/scan@"],
        ".github/workflows/release.yml" => &[
            "uses: {owner}/wax/setup@",
            "uses: {owner}/.github/.github/actions/sign-macos@",
            "identifier: dev.{owner}.dotfiles",
        ],
        "package.json" | "pnpm-lock.yaml" => &["@{owner}/oxlint-"],
        "pnpm-workspace.yaml" => return line.trim() == format!("- \"@{OWNER}/*\""),
        "vite.config.ts" => &["@{owner}/oxlint-config", "\"{owner}/no-comments\""],
        _ => return false,
    };
    let mut remaining = line.to_owned();
    for coordinate in coordinates {
        remaining = remaining.replace(&coordinate.replace("{owner}", OWNER), "");
    }
    !remaining.to_ascii_lowercase().contains(OWNER)
}

fn scan(root: &Path) -> Vec<String> {
    let git = |args: &[&str], allow_empty: bool| {
        let out = Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success() || (allow_empty && out.status.code() == Some(1)),
            "git {} failed: {}",
            args[0],
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    let paths = git(
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
        false,
    );
    let mut findings = Vec::new();
    for path in paths.split(|b| *b == 0) {
        let path = String::from_utf8_lossy(path);
        if path.to_ascii_lowercase().contains(OWNER) {
            findings.push(format!("path: {path:?}"));
        }
    }
    // Git terminates both path and line number with NUL. Never print matching contents.
    let data = git(
        &[
            "grep",
            "--untracked",
            "-z",
            "-n",
            "-i",
            "-a",
            OWNER,
            "--",
            ":!verify/vendor-neutral.ts",
        ],
        true,
    );
    let mut rest = data.as_slice();
    while !rest.is_empty() {
        let mut fields = rest.splitn(3, |b| *b == 0);
        let path = String::from_utf8_lossy(fields.next().unwrap());
        let number = std::str::from_utf8(fields.next().unwrap())
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let mut lines = fields.next().unwrap().splitn(2, |b| *b == b'\n');
        let line = String::from_utf8_lossy(lines.next().unwrap());
        if !allowed(&path, &line) {
            findings.push(format!("{path:?}:{number}"));
        }
        rest = lines.next().unwrap_or_default();
    }
    findings
}

#[test]
fn owner_names_are_limited_to_external_coordinates() {
    assert_eq!(scan(Path::new("../..")), Vec::<String>::new());
}

#[test]
fn scan_covers_untracked_paths_tracked_lines_and_mixed_content() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(root)
                .args(args)
                .status()
                .unwrap()
                .success()
        )
    };
    git(&["init", "-q"]);
    fs::write(
        root.join("LICENSE"),
        format!("Copyright (c) 2026 {OWNER}\n"),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "ignored\n").unwrap();
    fs::write(root.join("ignored"), OWNER).unwrap();
    git(&["add", "LICENSE"]);
    assert!(scan(root).is_empty());
    let upper = OWNER.to_ascii_uppercase();
    fs::write(
        root.join("LICENSE"),
        format!("Copyright (c) 2026 {OWNER} {upper}\n"),
    )
    .unwrap();
    fs::write(root.join(&upper), "").unwrap();
    fs::write(root.join("a:b\nc"), format!("ok\n{upper}\n")).unwrap();
    let findings = scan(root);
    assert_eq!(findings.len(), 3);
    for expected in [
        format!("path: {upper:?}"),
        "\"LICENSE\":1".into(),
        "\"a:b\\nc\":2".into(),
    ] {
        assert!(findings.contains(&expected), "{findings:?}");
    }
}
