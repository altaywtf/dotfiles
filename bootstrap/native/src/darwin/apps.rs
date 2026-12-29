use super::{download, require, verify};
use crate::Selection;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Error},
    path::Path,
    process::Command,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    apps: BTreeMap<String, App>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct App {
    archive: String,
    target: Option<String>,
    identifier: String,
    team: String,
    executable: Option<String>,
    url: String,
    version: String,
    sha256: String,
    #[serde(default)]
    personal_homebrew: bool,
}

fn inventory(source: &str) -> io::Result<BTreeMap<String, App>> {
    let Inventory { apps } = toml::from_str(source).map_err(Error::other)?;
    let mut names = BTreeSet::new();
    let mut ids = BTreeSet::new();
    for (key, app) in &apps {
        let token = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        };
        let bundle = |s: &str| {
            s.ends_with(".app")
                && !s.starts_with('.')
                && Path::new(s).file_name().is_some_and(|n| n == s)
        };
        let url = app.url();
        if !bundle(&app.archive)
            || !bundle(app.target())
            || !names.insert(app.target().to_lowercase())
            || !token(&app.identifier)
            || !ids.insert(app.identifier.to_lowercase())
            || !token(&app.team)
            || !token(app.version())
            || app.executable.as_deref().is_some_and(|s| !token(s))
            || app.sha256.len() != 64
            || !app.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            || !url.starts_with("https://")
            || url.contains(['{', '}'])
            || url::Url::parse(&url).is_err()
        {
            return Err(Error::other(format!(
                "Invalid or duplicate workstation app: {key}"
            )));
        }
    }
    Ok(apps)
}

impl App {
    fn target(&self) -> &str {
        self.target.as_deref().unwrap_or(&self.archive)
    }

    fn version(&self) -> &str {
        self.version.strip_prefix('v').unwrap_or(&self.version)
    }

    fn url(&self) -> String {
        self.url
            .replace("{tag}", &self.version)
            .replace("{version}", self.version())
            .replace("{sha256}", &self.sha256)
    }

    fn field(path: &Path, key: &str, expected: &str) -> io::Result<()> {
        let output = Command::new("/usr/bin/plutil")
            .args(["-extract", key, "raw", "-o", "-"])
            .arg(path.join("Contents/Info.plist"))
            .output()?;
        if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim() != expected {
            return Err(Error::other(format!(
                "Unexpected {key} in {}; expected {expected}",
                path.display()
            )));
        }
        Ok(())
    }

    fn identity(&self, path: &Path) -> io::Result<()> {
        if path.is_symlink() || !path.is_dir() {
            return Err(Error::other(format!(
                "Expected an application directory at {}",
                path.display()
            )));
        }
        let requirement = format!(
            "-R=anchor apple generic and identifier \"{}\" and certificate leaf[subject.OU] = \"{}\"",
            self.identifier, self.team
        );
        require(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--strict", &requirement])
                .arg(path),
        )?;
        Self::field(path, "CFBundleIdentifier", &self.identifier)?;
        if let Some(executable) = &self.executable {
            Self::field(path, "CFBundleExecutable", executable)?;
        }
        Ok(())
    }

    fn ensure(&self, home: &Path, check: bool) -> io::Result<()> {
        let dir = home.join("Applications");
        let target = dir.join(self.target());
        if target.is_symlink() || target.try_exists()? {
            return self.identity(&target);
        }
        // A cask being retired must not satisfy the standalone install before cleanup.
        let system = Path::new("/Applications").join(self.target());
        if !self.personal_homebrew && system.try_exists()? {
            return self.identity(&system);
        }
        if check {
            return Err(Error::other(format!("Missing {}", target.display())));
        }
        fs::create_dir_all(&dir)?;
        let stage = tempfile::tempdir_in(&dir)?;
        let archive = stage.path().join("app.zip");
        download(&self.url(), &archive, "120")?;
        verify(&archive, &self.sha256)?;
        require(
            Command::new("/usr/bin/ditto")
                .args(["-x", "-k"])
                .arg(archive)
                .arg(stage.path()),
        )?;
        let bundle = stage.path().join(&self.archive);
        self.identity(&bundle)?;
        Self::field(&bundle, "CFBundleShortVersionString", self.version())?;
        require(
            Command::new("/bin/chmod")
                .args(["-R", "u+rwX,go+rX,go-w"])
                .arg(&bundle),
        )?;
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
        self.identity(&target)
    }
}

const SOURCE: &str = include_str!("../../../darwin/apps.toml");

pub(super) fn slopwake(home: &Path, check: bool) -> io::Result<()> {
    inventory(SOURCE)?
        .get("slopwake")
        .ok_or_else(|| Error::other("Missing slopwake pin"))?
        .ensure(home, check)
}

pub(crate) fn run(home: &Path, profile: Selection, check: bool) -> io::Result<()> {
    for (key, app) in inventory(SOURCE)? {
        if app.personal_homebrew && profile == Selection::WorkstationPersonal {
            continue;
        }
        app.ensure(home, check)
            .map_err(|e| Error::new(e.kind(), format!("{key}: {e}")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_expand_to_release_archives() {
        let apps = inventory(SOURCE).unwrap();
        let switchblade = &apps["switchblade"];
        assert!(switchblade.url().ends_with(&format!(
            "/v{0}/Switchblade-{0}-macos-arm64.zip",
            switchblade.version()
        )));
        let hex = &apps["hex-blood"];
        assert_eq!(
            hex.url(),
            format!("https://anoma.ly/release/hex/files/{}/Hex.zip", hex.sha256)
        );
        assert_eq!(hex.executable.as_deref(), Some("blood-hex"));
        assert!(apps["slopwake"].personal_homebrew);
        assert!(!hex.personal_homebrew && !switchblade.personal_homebrew);
    }

    #[test]
    fn invalid_pins_fail_before_any_installation() {
        for (from, to) in [
            ("Blood Hex.app", "../Hex.app"),
            ("Blood Hex.app", "switchblade.app"),
            ("anomaly.hex", "anomaly.switchblade"),
            ("https://", "http://"),
            ("{sha256}", "{missing}"),
            ("sha256 = \"", "sha256 = \"x"),
            ("5NZ4Q7NXJ4", "invalid team"),
        ] {
            assert!(inventory(&SOURCE.replace(from, to)).is_err(), "{to}");
        }
    }

    #[test]
    fn checks_and_conflicts_never_install() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let apps = inventory(SOURCE)?;
        let app = &apps["slopwake"];
        let dir = home.path().join("Applications");
        assert!(app.ensure(home.path(), true).is_err());
        assert!(!dir.exists());
        fs::create_dir(&dir)?;
        let target = dir.join(app.target());
        std::os::unix::fs::symlink("missing", &target)?;
        assert!(app.ensure(home.path(), false).is_err());
        assert_eq!(target.read_link()?, Path::new("missing"));
        Ok(())
    }
}
