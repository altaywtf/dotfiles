//! Run from the checkout root with the profile Rust pin:
//! ```sh
//! rust=$(sed -nE 's/^rust = "([^"]+)"$/rust@\1/p' chezmoi/.chezmoitemplates/mise.toml)
//! mkdir -p bootstrap/native/target
//! mise --no-config x "$rust" -- rustc --edition=2024 verify/tooling/main.rs -o bootstrap/native/target/tooling
//! bootstrap/native/target/tooling
//! ```
//! Default: report review leads. Add --fail-on-findings for retirement rehearsals.
//! Exit 1 for findings in that mode, 2 for usage errors or incomplete scans.

mod inventory;

use std::{
    env, fs,
    io::{self, Write},
    process::{Command, ExitCode, Stdio},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// Only these reviewed blobs contain binary artwork or the detector's own
// vocabulary and controls. A changed file is scanned, even at the same path.
// Review the diff before refreshing with `git hash-object --no-filters FILE`.
fn reviewed(path: &str, bytes: &[u8]) -> Result<bool> {
    let expected = match path {
        "assets/banner.png" => "47694f4a5772fc7f72a200d8d3638e7df51c1afb",
        "assets/icon.png" => "a203070785ace147a6bae2f8d912ee40f99358a4",
        "verify/tooling/inventory.rs" => "796f5987b20eb36c9fd89224de912dabbfbe89ba",
        "bootstrap/native/tests/tooling.rs" => "b8309abea819e45aa5c4e96623e23f6ca056a30b",
        _ => return Ok(false),
    };
    let mut child = Command::new("git")
        .args(["hash-object", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(bytes)?;
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(format!("could not identify {path:?}").into());
    }
    Ok(str::from_utf8(&output.stdout)?.trim_end() == expected)
}

fn scan() -> Result<bool> {
    let strict = match env::args_os().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [flag] if flag == "--fail-on-findings" => true,
        _ => return Err("usage: tooling [--fail-on-findings]".into()),
    };
    let files = Command::new("git")
        .args(["ls-files", "-z", "--cached", "--deduplicate", "--full-name"])
        .output()?;
    if !files.status.success() {
        return Err(String::from_utf8_lossy(&files.stderr).into_owned().into());
    }
    let paths = str::from_utf8(&files.stdout)?;
    if !paths
        .split_terminator('\0')
        .any(|path| path == "verify/tooling/main.rs")
        || !std::path::Path::new(".git").try_exists()?
    {
        return Err("run from the checkout root with the audit tracked".into());
    }
    let mut found = false;
    let mut out = io::stdout().lock();
    for path in paths.split_terminator('\0') {
        if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
            return Err(format!("expected a regular file: {path:?}").into());
        }
        let bytes = fs::read(path).map_err(|e| format!("{path:?}: {e}"))?;
        if reviewed(path, &bytes)? {
            continue;
        }
        if bytes.contains(&0) {
            return Err(format!("unexpected NUL in {path:?}").into());
        }
        let text = str::from_utf8(&bytes).map_err(|e| format!("{path:?}: {e}"))?;
        for (line, kind) in inventory::findings(path, text) {
            writeln!(out, "{kind}\t{path:?}:{line}")?;
            found |= kind != "profile-pin";
        }
    }
    out.flush()?;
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
