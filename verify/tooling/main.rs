//! Run from the checkout root with the profile Rust pin:
//! ```sh
//! rust=$(sed -nE 's/^rust = "([^"]+)"$/rust@\1/p' chezmoi/.chezmoitemplates/mise.toml)
//! mkdir -p bootstrap/native/target
//! mise --no-config x "$rust" -- rustc --edition=2024 verify/tooling/main.rs -o bootstrap/native/target/tooling
//! bootstrap/native/target/tooling
//! ```
//! Default: report review leads. Add --fail-on-findings for retirement rehearsals.
//! Exit 1 for findings in that mode, 2 for usage errors or incomplete scans.
//! Findings already present in the reviewed revision are not repeated.
//! After changing the detector, list every match and compare it with the old report:
//! ```sh
//! bootstrap/native/target/tooling --reviewed "$(git hash-object -t tree /dev/null)"
//! ```
//! That lists the binary files last and exits 2, since none of them are reviewed.

mod inventory;

use std::{
    collections::HashMap,
    env, fs,
    io::{self, Write},
    process::{Command, ExitCode},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// Every finding in this revision was reviewed. After reviewing newer findings,
// advance it to the commit on main that contains them.
const REVIEWED: &str = "abd78ad2617d48c3c4bdcea74af93800ac92dee9";
const USAGE: &str = "usage: tooling [--fail-on-findings] [--reviewed REVISION]";

fn git(args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git").args(args).output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    Ok(output.stdout)
}

/// Adds the text of each line, which is empty for a filename finding in an empty file.
fn findings<'a>(path: &str, text: &'a str) -> Vec<(usize, &'static str, &'a str)> {
    let lines: Vec<_> = text.lines().collect();
    inventory::findings(path, text)
        .into_iter()
        .map(|(line, kind)| (line, kind, lines.get(line - 1).copied().unwrap_or_default()))
        .collect()
}

fn scan() -> Result<bool> {
    let (mut strict, mut revision) = (false, REVIEWED.to_owned());
    let mut args = env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--fail-on-findings") => strict = true,
            Some("--reviewed") => {
                let value = args.next().and_then(|value| value.into_string().ok());
                revision = value.ok_or(USAGE)?;
            }
            _ => return Err(USAGE.into()),
        }
    }
    let files = git(&["ls-files", "-z", "--cached", "--deduplicate", "--full-name"])?;
    let paths = str::from_utf8(&files)?;
    if !paths
        .split_terminator('\0')
        .any(|path| path == "verify/tooling/main.rs")
        || !std::path::Path::new(".git").try_exists()?
    {
        return Err("run from the checkout root with the audit tracked".into());
    }
    let tree = format!("{revision}^{{tree}}");
    let tree = git(&["rev-parse", "--verify", "--end-of-options", &tree])
        .map_err(|e| format!("reviewed revision {revision:?} is unavailable; fetch it: {e}"))?;
    let tree = str::from_utf8(&tree)?.trim_end();
    let mut found = false;
    let mut binary = Vec::new();
    let mut out = io::stdout().lock();
    for path in paths.split_terminator('\0') {
        if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
            return Err(format!("expected a regular file: {path:?}").into());
        }
        let bytes = fs::read(path).map_err(|e| format!("{path:?}: {e}"))?;
        // Source and tooling files are never reviewed away. A path missing from
        // the reviewed tree has nothing reviewed.
        let reviewed = || git(&["cat-file", "blob", &format!("{tree}:{path}")]).ok();
        let file_finding = !inventory::findings(path, "").is_empty();
        let text = match str::from_utf8(&bytes) {
            Ok(text) if !bytes.contains(&0) => text,
            _ if !file_finding && reviewed().as_ref() == Some(&bytes) => continue,
            _ => {
                binary.push(path);
                continue;
            }
        };
        let current = findings(path, text);
        if current.is_empty() {
            continue;
        }
        // Match by category and exact line, so moved lines stay reviewed while
        // edited lines and extra copies come back.
        let old = (!file_finding).then(reviewed).flatten();
        let mut known = HashMap::new();
        if let Some(text) = old.as_deref().and_then(|bytes| str::from_utf8(bytes).ok()) {
            for (_, kind, content) in findings(path, text) {
                *known.entry((kind, content)).or_insert(0) += 1;
            }
        }
        for (line, kind, content) in current {
            if kind != "profile-pin"
                && let Some(count) = known.get_mut(&(kind, content))
                && *count > 0
            {
                *count -= 1;
                continue;
            }
            writeln!(out, "{kind}\t{path:?}:{line}")?;
            found |= kind != "profile-pin";
        }
    }
    out.flush()?;
    if !binary.is_empty() {
        return Err(format!("unreviewed binary files: {binary:?}").into());
    }
    Ok(strict && found)
}

fn main() -> ExitCode {
    match scan() {
        Ok(false) => ExitCode::SUCCESS,
        Ok(true) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("tooling: {error}");
            ExitCode::from(2)
        }
    }
}
