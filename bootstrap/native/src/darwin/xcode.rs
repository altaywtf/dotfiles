use crate::clients::capture;
use serde::Deserialize;
use std::{
    env, fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};

type Result<T> = std::result::Result<T, (u8, String)>;

#[derive(Deserialize)]
struct Pin {
    version: u8,
    release: String,
    build: String,
}

fn pin(repo: &Path) -> Result<Pin> {
    let path = env::var_os("DOTFILES_XCODE_FILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.join("chezmoi/.chezmoidata/xcode.json"));
    let bytes = fs::read(&path)
        .map_err(|e| (1, format!("cannot read Xcode pin {}: {e}", path.display())))?;
    let invalid = || (1, format!("Xcode pin {} is invalid", path.display()));
    let pin: Pin = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if pin.version != 1
        || !pin
            .release
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()))
        || pin.build.is_empty()
        || !pin.build.bytes().all(|c| c.is_ascii_alphanumeric())
    {
        return Err(invalid());
    }
    Ok(pin)
}

struct Release<'a> {
    version: &'a str,
    build: &'a str,
    selected: bool,
}

fn catalog(text: &str) -> impl Iterator<Item = Release<'_>> {
    text.lines().filter_map(|line| {
        let row = line.split('\t').next()?.trim();
        let (label, suffix) = row.split_once(") [")?;
        let (arch, flags) = suffix.split_once(']')?;
        if !matches!(arch, "Apple Silicon" | "Intel" | "Universal") {
            return None;
        }
        let (version, build) = label.rsplit_once(" (")?;
        Some(Release {
            version,
            build,
            selected: flags.contains("(Selected)") || flags.contains("(Installed, Selected)"),
        })
    })
}

fn selected(installed: &str) -> Result<Option<Release<'_>>> {
    let mut selected = catalog(installed).filter(|row| row.selected);
    let first = selected.next();
    if selected.next().is_some() {
        return Err((1, "xcodes reported multiple selected releases".into()));
    }
    Ok(first)
}

fn verify(pin: &Pin, installed: &str) -> Result<String> {
    let Some(row) = selected(installed)? else {
        return Err((1, "no Xcode is selected; run mise run xcode:install".into()));
    };
    if row.version != pin.release || row.build != pin.build {
        return Err((
            1,
            format!(
                "selected Xcode is {} ({}); pin is {} ({})",
                row.version, row.build, pin.release, pin.build
            ),
        ));
    }
    Ok(format!(
        "Xcode {} ({}) matches the pin",
        pin.release, pin.build
    ))
}

// xcodes install and select take a version, so a different build is ambiguous.
fn present(pin: &Pin, text: &str) -> Result<bool> {
    let mut found = false;
    for row in catalog(text).filter(|row| row.version == pin.release) {
        if row.build != pin.build {
            return Err((
                1,
                format!(
                    "xcodes reports Xcode {} ({}); expected build {}",
                    row.version, row.build, pin.build
                ),
            ));
        }
        found = true;
    }
    Ok(found)
}

fn code(status: Option<i32>) -> u8 {
    status.and_then(|n| u8::try_from(n).ok()).unwrap_or(1)
}

fn read(command: &mut Command, label: &str) -> Result<String> {
    let reply = capture(command, label).map_err(|e| (1, format!("{label}: {e}")))?;
    let status = code(reply.code);
    if status != 0 {
        return Err((
            status,
            format!("{label} exited {status}: {}", reply.stderr.trim()),
        ));
    }
    Ok(reply.stdout)
}

fn owned_xcodes() -> Result<PathBuf> {
    let output = read(Command::new("brew").arg("--prefix"), "brew --prefix")?;
    let prefix = Path::new(output.trim());
    if !prefix.is_absolute() || !prefix.is_dir() {
        return Err((1, "Invalid Homebrew prefix".into()));
    }
    let owner = prefix.metadata().map_err(|e| (1, e.to_string()))?.uid();
    if owner != rustix::process::getuid().as_raw() {
        return Err((
            1,
            format!("Homebrew mutations must run as prefix owner (uid {owner})"),
        ));
    }
    Ok(prefix.join("bin/xcodes"))
}

fn privileged(program: &Path, args: &[&str]) -> Result<()> {
    let status = Command::new("sudo")
        .arg("-n")
        .arg(program)
        .args(args)
        .status()
        .map_err(|e| (1, format!("sudo: {e}")))?;
    if !status.success() {
        let status = code(status.code());
        return Err((
            status,
            format!(
                "sudo exited {status}; run `sudo {} {}` in a terminal, then retry",
                program.display(),
                args.join(" ")
            ),
        ));
    }
    Ok(())
}

pub(super) fn run(repo: &Path, check: bool) -> Result<String> {
    let pin = pin(repo)?;
    let binary = if check {
        PathBuf::from("xcodes")
    } else {
        owned_xcodes()?
    };
    let query = |arg: &str| {
        read(
            Command::new(&binary).env("NO_COLOR", "1").arg(arg),
            &format!("xcodes {arg}"),
        )
    };
    let installed = query("installed")?;
    if check || selected(&installed)?.is_some_and(|row| row.version == pin.release) {
        return verify(&pin, &installed);
    }
    if !present(&pin, &installed)? {
        if !present(&pin, &query("list")?)? {
            return Err((
                1,
                format!("no stable Xcode {} is available from xcodes", pin.release),
            ));
        }
        let status = Command::new(&binary)
            .env("NO_COLOR", "1")
            .args([
                "install",
                &pin.release,
                "--update",
                "--experimental-unxip",
                "--no-superuser",
                "--no-color",
            ])
            .status()
            .map_err(|e| (1, format!("xcodes install: {e}")))?;
        if !status.success() {
            let status = code(status.code());
            return Err((
                status,
                format!(
                    "xcodes install exited {status}; complete Apple ID authentication in a terminal if needed"
                ),
            ));
        }
        if !present(&pin, &query("installed")?)? {
            return Err((1, "xcodes did not install the pinned release".into()));
        }
    }
    privileged(&binary, &["select", "--no-color", &pin.release])?;
    let selected = verify(&pin, &query("installed")?)?;
    privileged(Path::new("/usr/bin/xcodebuild"), &["-license", "accept"])?;
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_selected_build() {
        let pin = Pin {
            version: 1,
            release: "27.3".into(),
            build: "27C47".into(),
        };
        assert!(
            verify(
                &pin,
                "27.3 (27C47) [Apple Silicon] (Selected)\t/Applications/Xcode.app"
            )
            .is_ok()
        );
        assert!(verify(&pin, "27.3 (27C48) [Universal] (Selected)").is_err());
        assert!(verify(&pin, "27.3 (27C47) [Universal] (Installed)").is_err());
    }
}
