use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Error},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use wait_timeout::ChildExt;

mod brew;
mod helium;
mod host;
mod policy;
mod xcode;
pub(crate) use brew::{check_packages, maintain_packages};
pub(crate) use host::check_host;
pub(crate) use policy::apply_photos;

fn require(command: &mut Command) -> io::Result<()> {
    let mut child = command.stdin(Stdio::null()).spawn()?;
    match child.wait_timeout(Duration::from_secs(330)) {
        Ok(Some(status)) if status.success() => Ok(()),
        Ok(Some(status)) => Err(Error::other(format!(
            "{:?} exited with {status}",
            command.get_program()
        ))),
        result => {
            let _ = child.kill();
            child.wait()?;
            result?;
            Err(Error::new(io::ErrorKind::TimedOut, "macOS setup timed out"))
        }
    }
}

fn verify(file: &Path, expected: &str) -> io::Result<()> {
    let mut hash = Sha256::new();
    use std::io::BufRead;
    let mut input = io::BufReader::new(fs::File::open(file)?);
    loop {
        let bytes = input.fill_buf()?;
        if bytes.is_empty() {
            break;
        }
        let count = bytes.len();
        hash.update(bytes);
        input.consume(count);
    }
    if hex::encode(hash.finalize()) != expected {
        return Err(Error::other(format!(
            "{} failed SHA-256 verification",
            file.display()
        )));
    }
    Ok(())
}

fn download(url: &str, path: &Path, timeout: &str) -> io::Result<()> {
    require(
        Command::new("/usr/bin/curl")
            .args([
                "-q",
                "-fsSL",
                "--proto",
                "=https",
                "--max-time",
                timeout,
                "-o",
            ])
            .arg(path)
            .arg(url),
    )
}

#[derive(Deserialize)]
struct Fonts {
    url: String,
    sha256: String,
    directory: String,
    files: BTreeMap<String, String>,
}

pub(crate) fn openmono(home: &Path, check: bool) -> io::Result<()> {
    let fonts: Fonts = serde_json::from_str(include_str!("../../openmono.json"))?;
    let dir = home.join("Library/Fonts");
    let mut missing = vec![];
    for (name, hash) in &fonts.files {
        let path = dir.join(name);
        if !path.try_exists()? && !path.is_symlink() {
            missing.push((name, hash));
        } else if !path.is_file() || verify(&path, hash).is_err() {
            return Err(Error::other(format!(
                "{} differs; move it aside and repeat the original dotfiles apply command",
                path.display()
            )));
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    if check {
        return Err(Error::other("Missing OpenMono fonts"));
    }
    fs::create_dir_all(&dir)?;
    let stage = tempfile::tempdir_in(&dir)?;
    let archive = stage.path().join("fonts.zip");
    download(&fonts.url, &archive, "120")?;
    verify(&archive, &fonts.sha256)?;
    require(
        Command::new("/usr/bin/unzip")
            .arg("-jq")
            .arg(&archive)
            .args(
                missing
                    .iter()
                    .map(|(name, _)| format!("{}/{name}", fonts.directory)),
            )
            .arg("-d")
            .arg(stage.path()),
    )?;
    for (name, hash) in &missing {
        verify(&stage.path().join(name), hash)?;
    }
    for (name, _) in missing {
        fs::hard_link(stage.path().join(name), dir.join(name))?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct App {
    version: String,
    digest: String,
    base: String,
    identifier: String,
    team: String,
}

pub(crate) fn slopwake(home: &Path, check: bool) -> io::Result<()> {
    let app: App = serde_json::from_str(include_str!("../../darwin/slopwake.json"))?;
    let dir = home.join("Applications");
    let target = dir.join("slopwake.app");
    let requirement = format!(
        "-R=anchor apple generic and identifier \"{}\" and certificate leaf[subject.OU] = \"{}\"",
        app.identifier, app.team
    );
    let signed = |path: &Path| {
        require(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--strict", &requirement])
                .arg(path),
        )
    };
    if target.try_exists()? {
        return signed(&target);
    }
    if check || target.is_symlink() {
        return Err(Error::other("Missing slopwake application"));
    }
    fs::create_dir_all(&dir)?;
    let stage = tempfile::tempdir_in(&dir)?;
    let archive = stage.path().join("app.zip");
    // Renovate resolves the archive digest by release tag, so the pin keeps its `v`.
    let version = app
        .version
        .strip_prefix('v')
        .ok_or_else(|| Error::other("slopwake pin must be a release tag"))?;
    let url = format!(
        "{}{}/slopwake-{version}-macos-universal.zip",
        app.base, app.version
    );
    download(&url, &archive, "120")?;
    verify(&archive, &app.digest)?;
    require(
        Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(archive)
            .arg(stage.path()),
    )?;
    let bundle = stage.path().join("slopwake.app");
    for (key, value) in [
        ("CFBundleIdentifier", app.identifier.as_str()),
        ("CFBundleShortVersionString", version),
    ] {
        let output = Command::new("/usr/bin/plutil")
            .args(["-extract", key, "raw", "-o", "-"])
            .arg(bundle.join("Contents/Info.plist"))
            .output()?;
        if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim() != value {
            return Err(Error::other(format!("Unexpected slopwake {key}")));
        }
    }
    require(
        Command::new("/bin/chmod")
            .args(["-R", "u+rwX,go+rX,go-w"])
            .arg(&bundle),
    )?;
    signed(&bundle)?;
    require(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&bundle),
    )?;
    require(
        Command::new("/usr/sbin/spctl")
            .args(["--assess", "--type", "execute"])
            .arg(&bundle),
    )?;
    fs::rename(bundle, &target)?;
    signed(&target)
}

#[derive(Deserialize)]
struct Manifest {
    app: String,
    artifact: String,
    channel: String,
    release: Release,
}
#[derive(Deserialize)]
struct Release {
    version: String,
    targets: BTreeMap<String, Build>,
}
#[derive(Deserialize)]
struct Build {
    url: String,
    sha256: String,
}

fn browse_build(raw: &[u8]) -> io::Result<Build> {
    let mut doc: Manifest = serde_json::from_slice(raw)?;
    let invalid = || Error::other("Invalid Browse release manifest");
    if doc.app != "browse"
        || doc.artifact != "cli"
        || doc.channel != "stable"
        || doc.release.version.is_empty()
    {
        return Err(invalid());
    }
    let target = if cfg!(target_arch = "aarch64") {
        "macos-arm64"
    } else {
        "macos-x64"
    };
    let build = doc.release.targets.remove(target).ok_or_else(|| {
        Error::other(format!(
            "Browse {} has no {target} build",
            doc.release.version
        ))
    })?;
    if !build.url.starts_with("/release/")
        || !build.url.ends_with(".tgz")
        || build.url.contains("..")
        || !build
            .url
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-/".contains(&c))
        || build.sha256.len() != 64
        || !build.sha256.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err(invalid());
    }
    Ok(build)
}

#[cfg(test)]
mod browse_tests;

pub(crate) fn browse(home: &Path, check: bool) -> io::Result<()> {
    install_browse(home, check, download)
}

fn install_browse(
    home: &Path,
    check: bool,
    mut fetch: impl FnMut(&str, &Path, &str) -> io::Result<()>,
) -> io::Result<()> {
    let dir = home.join(".local/bin");
    let target = dir.join("browse");
    let working = |path: &Path| require(Command::new(path).arg("version").stdout(Stdio::null()));
    if working(&target).is_ok() {
        return Ok(());
    }
    if check {
        return Err(Error::other("Browse is missing or cannot run"));
    }
    fs::create_dir_all(&dir)?;
    let stage = tempfile::tempdir_in(&dir)?;
    let manifest = stage.path().join("stable.json");
    fetch(
        "https://anoma.ly/release/browse/cli/stable.json",
        &manifest,
        "30",
    )?;
    let build = browse_build(&fs::read(manifest)?)?;
    let archive = stage.path().join("browse.tgz");
    fetch(&format!("https://anoma.ly{}", build.url), &archive, "300")?;
    verify(&archive, &build.sha256)?;
    let binary = stage.path().join("browse");
    require(
        Command::new("/usr/bin/tar")
            .arg("-xOzf")
            .arg(archive)
            .arg("package/bin/browse")
            .stdout(fs::File::create_new(&binary)?),
    )?;
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
    working(&binary)?;
    fs::rename(binary, target)
}

pub(super) fn run(home: &Path, args: &[String]) -> Result<String, (u8, String)> {
    let usage = || {
        (
            2,
            "Usage: dotfiles darwin check|apply openmono|slopwake|browse|xcode|desktop\n       dotfiles darwin check|apply power [--profile PROFILE]\n       dotfiles darwin apply helium [--skip-running]\n       dotfiles darwin apply app-store [--dry-run]\n       dotfiles darwin check|apply|cleanup packages --profile PROFILE".to_string(),
        )
    };
    let [action, name, rest @ ..] = args else {
        return Err(usage());
    };
    if !home.is_absolute()
        || !(matches!(action.as_str(), "check" | "apply")
            || (action == "cleanup" && name == "packages"))
    {
        return Err(usage());
    }
    let check = action == "check";
    match (name.as_str(), rest) {
        ("packages", [flag, profile]) if flag == "--profile" => {
            return brew::packages(home, profile, action);
        }
        ("power", flags) => {
            let explicit = match flags {
                [] => None,
                [flag, name] if flag == "--profile" => {
                    Some(serde_json::from_value(name.as_str().into()).map_err(|_| usage())?)
                }
                _ => return Err(usage()),
            };
            let state = crate::inspect(home).map_err(|e| (3, e.to_string()))?;
            if state.pending.is_some() {
                return Err((
                    3,
                    "Finish the pending profile switch before changing power settings".into(),
                ));
            }
            if matches!(
                explicit.or(state.recorded),
                Some(crate::Selection::Agent | crate::Selection::DevboxManaged)
            ) {
                return Err(usage());
            }
            policy::power(check)
        }
        ("desktop", []) => host::desktop(Path::new("."), home, check),
        ("app-store", []) if !check => policy::app_store(false),
        ("app-store", [flag]) if !check && flag == "--dry-run" => policy::app_store(true),
        ("helium", []) if !check => helium::apply(home, false),
        ("helium", [flag]) if !check && flag == "--skip-running" => helium::apply(home, true),
        ("openmono", []) => openmono(home, check),
        ("slopwake", []) => slopwake(home, check),
        ("browse", []) => browse(home, check),
        ("xcode", []) => return xcode::run(home, Path::new("."), check),
        _ => return Err(usage()),
    }
    .map_err(|e| (1, e.to_string()))?;
    Ok(format!("{name} ready"))
}
