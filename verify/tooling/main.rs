//! Run from the checkout root with the profile Rust pin:
//! ```sh
//! rust=$(sed -nE 's/^rust = "([^"]+)"$/rust@\1/p' chezmoi/.chezmoitemplates/mise.toml)
//! mkdir -p bootstrap/native/target
//! mise --no-config x "$rust" -- rustc --edition=2024 verify/tooling/main.rs -o bootstrap/native/target/tooling
//! bootstrap/native/target/tooling
//! ```
//! Findings are review leads, including historical fixtures and negative checks.
//! Only an incomplete scan fails. Never execute the commands being inventoried.

mod inventory;

use std::{fs, io, process::Command};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let files = Command::new("git")
        .args(["ls-files", "-z", "--cached", "--deduplicate"])
        .output()?;
    if !files.status.success() {
        return Err(String::from_utf8_lossy(&files.stderr).into_owned().into());
    }
    let paths = str::from_utf8(&files.stdout)?;
    if !paths
        .split_terminator('\0')
        .any(|path| path == "verify/tooling/main.rs")
    {
        return Err("run from the checkout root with the audit tracked".into());
    }
    for path in paths.split_terminator('\0') {
        if !fs::symlink_metadata(path)?.is_file() {
            return Err(format!("expected a regular file: {path:?}").into());
        }
        let bytes =
            fs::read(path).map_err(|e| io::Error::new(e.kind(), format!("{path:?}: {e}")))?;
        if bytes.contains(&0) {
            continue;
        }
        for (line, kind) in inventory::findings(path, str::from_utf8(&bytes)?) {
            println!("{kind}\t{path:?}:{line}");
        }
    }
    Ok(())
}
