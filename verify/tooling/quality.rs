//! Repository checks that do not need to build a profile installer.
mod inventory;

use std::{collections::BTreeSet, env, io::Write, path::Path, process::Command};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> Result<()> {
    let files = Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output()?;
    if !files.status.success() {
        return Err(String::from_utf8_lossy(&files.stderr).into_owned().into());
    }
    let mut sources = BTreeSet::new();
    let mut roots = vec![
        "bootstrap/native/src/lib.rs",
        "bootstrap/native/src/main.rs",
        "bootstrap/windows/src/main.rs",
        "verify/lab/main.rs",
        "verify/lab/installed.rs",
        "verify/lab/published.rs",
        "verify/lab/promotion.rs",
        "verify/tooling/main.rs",
        "verify/tooling/quality.rs",
    ];
    let mut failed = false;
    for (entry, guide) in [
        ("verify/lab/installed.rs", "verify/lab/INSTALLED.md"),
        ("verify/lab/published.rs", "verify/lab/PUBLISHED.md"),
        ("verify/lab/promotion.rs", "mise.toml"),
        ("cached.rs", "verify/lab/README.md"),
        ("verify/tooling/main.rs", "mise.toml"),
        ("verify/lab/main.rs", "mise.toml"),
    ] {
        if !std::fs::read_to_string(guide)?.contains(entry) {
            eprintln!("missing invocation of {entry} in {guide}");
            failed = true;
        }
    }
    for name in str::from_utf8(&files.stdout)?.split_terminator('\0') {
        if !inventory::findings(name, "").is_empty() {
            eprintln!("retired source or tooling: {name:?}");
            failed = true;
        }
        if name.starts_with("verify/")
            && !name.ends_with(".rs")
            && !name.ends_with(".md")
            && !matches!(name, "verify/release.sh" | "verify/sandbox.sh")
        {
            eprintln!("unreviewed verification tool: {name:?}");
            failed = true;
        }
        if !name.ends_with(".rs") {
            continue;
        }
        let path = Path::new(name);
        if !path.symlink_metadata()?.is_file() || name.contains(['\r', '\n']) {
            return Err(format!("invalid Rust source: {name:?}").into());
        }
        if matches!(
            path.parent().and_then(Path::to_str),
            Some("bootstrap/native/tests" | "bootstrap/windows/tests")
        ) {
            roots.push(name);
        }
        sources.insert(path.canonicalize()?);
    }
    if !sources.contains(&env::current_dir()?.join("verify/tooling/quality.rs")) {
        return Err("run from the checkout root".into());
    }
    // The pinned formatter visits modules even behind platform cfgs. Compare
    // its traversal with Git so a disconnected file cannot silently pass.
    let fmt = Command::new("rustfmt")
        .args(["--edition", "2024", "--check", "--verbose"])
        .args(roots)
        .output()?;
    if !fmt.status.success() {
        std::io::stderr().write_all(&fmt.stdout)?;
        std::io::stderr().write_all(&fmt.stderr)?;
        return Err("rustfmt failed".into());
    }
    for stream in [&fmt.stdout, &fmt.stderr] {
        for line in str::from_utf8(stream)?.lines() {
            if let Some(path) = line.strip_prefix("Formatting ") {
                sources.remove(&Path::new(path).canonicalize()?);
            }
        }
    }
    for source in sources {
        eprintln!("unreferenced Rust source: {source:?}");
        failed = true;
    }
    if failed {
        return Err("repository source checks failed".into());
    }
    Ok(())
}
