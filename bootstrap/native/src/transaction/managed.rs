use super::{Selection, Transaction};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, FileTimes};
use std::io::{self, Error, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use tempfile::NamedTempFile;
use time::{OffsetDateTime, macros::format_description};

struct Source<'a> {
    renderer: &'a Path,
    home: &'a Path,
    source: &'a Path,
    target: Selection,
    temporary: bool,
}

#[derive(Deserialize)]
struct History {
    #[serde(rename = "entryState")]
    entries: HashMap<PathBuf, Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "contentsSHA256")]
    digest: Option<String>,
    mode: Option<u32>,
}

#[derive(PartialEq)]
struct Snapshot(Option<(u64, u64, u64, i64, i64)>);

impl Snapshot {
    fn read(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        match fs::symlink_metadata(path) {
            Ok(m) => Ok(Self(Some((
                m.dev(),
                m.ino(),
                m.len(),
                m.ctime(),
                m.ctime_nsec(),
            )))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self(None)),
            Err(e) => Err(e),
        }
    }

    fn check(&self, path: &Path) -> io::Result<()> {
        if *self != Self::read(path)? {
            return Err(Error::other(format!(
                "{} changed during backup; retry",
                path.display()
            )));
        }
        Ok(())
    }
}

impl History {
    fn unchanged(&self, path: &Path) -> io::Result<bool> {
        let Some(entry) = self.entries.get(path) else {
            return Ok(false);
        };
        let bytes = match (entry.kind.as_str(), path.is_symlink()) {
            ("symlink", true) => fs::read_link(path)?.as_os_str().as_bytes().to_vec(),
            ("file", false)
                if entry.mode == Some(fs::metadata(path)?.permissions().mode() & 0o777) =>
            {
                fs::read(path)?
            }
            _ => return Ok(false),
        };
        Ok(entry
            .digest
            .as_ref()
            .is_some_and(|d| *d == hex::encode(Sha256::digest(bytes))))
    }
}

impl Source<'_> {
    fn command(&self) -> Command {
        let mut cmd = Command::new(self.renderer);
        if std::env::var_os("HOME").as_deref() != Some(self.home.as_os_str()) {
            cmd.env("XDG_CONFIG_HOME", self.home.join(".config"))
                .env("XDG_CACHE_HOME", self.home.join(".cache"))
                .env("XDG_DATA_HOME", self.home.join(".local/share"))
                .env("XDG_STATE_HOME", self.home.join(".local/state"));
        }
        cmd.env("HOME", self.home)
            .arg("--source")
            .arg(self.source)
            .arg("--destination")
            .arg(self.home)
            .arg("--override-data")
            .arg(
                serde_json::json!({"profile":self.target.facts(),"temporarySource":self.temporary})
                    .to_string(),
            );
        cmd
    }

    fn drift(&self, state: &Path) -> io::Result<()> {
        let output = self
            .command()
            .arg("--persistent-state")
            .arg(state)
            .args(["status", "--path-style", "absolute"])
            .output()?;
        if !output.status.success() {
            return Err(Error::other("chezmoi status failed"));
        }
        let mut broken = Vec::new();
        for line in String::from_utf8(output.stdout)
            .map_err(Error::other)?
            .lines()
        {
            let invalid = || Error::other("Unexpected chezmoi status");
            let [_, change, b' ', ..] = line.as_bytes() else {
                return Err(invalid());
            };
            if *change == b' ' {
                continue;
            }
            let name = line.get(3..).ok_or_else(invalid)?;
            let path = Path::new(name);
            let relative = path.strip_prefix(self.home).map_err(|_| invalid())?;
            if relative.as_os_str().is_empty()
                || !relative
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
            {
                return Err(invalid());
            }
            match fs::metadata(path) {
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    broken.push(format!("missing {name}; run ./dotfiles apply"))
                }
                Err(e) => return Err(e),
                Ok(info) if info.is_file() && info.len() == 0 => broken.push(format!(
                    "empty {name}; remove it, then run ./dotfiles apply"
                )),
                Ok(_) => eprintln!("warning: {name} differs; the next apply overwrites it"),
            }
        }
        if broken.is_empty() {
            Ok(())
        } else {
            Err(Error::other(broken.join("\n")))
        }
    }

    fn targets(&self, kind: &str) -> io::Result<Vec<PathBuf>> {
        let output = self
            .command()
            .args(["managed", "--include", kind, "--path-style", "absolute"])
            .output()?;
        if !output.status.success() {
            return Err(Error::other(format!(
                "chezmoi managed failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let paths = String::from_utf8(output.stdout).map_err(Error::other)?;
        paths
            .lines()
            .map(|s| {
                let path = Path::new(s);
                let relative = path.strip_prefix(self.home).map_err(Error::other)?;
                if relative.as_os_str().is_empty()
                    || !relative
                        .components()
                        .all(|c| matches!(c, Component::Normal(_)))
                {
                    return Err(Error::other("unexpected managed path"));
                }
                let mut dir = self.home.to_owned();
                for part in relative
                    .parent()
                    .ok_or_else(|| Error::other("missing parent"))?
                    .components()
                {
                    dir.push(part);
                    if dir.is_symlink() {
                        return Err(Error::other(format!(
                            "refusing linked parent {}",
                            dir.display()
                        )));
                    }
                }
                Ok(path.to_owned())
            })
            .collect()
    }

    fn differs(&self, path: &Path, link: bool) -> io::Result<bool> {
        let info = match fs::symlink_metadata(path) {
            Ok(info) => info,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        if !info.is_file() && !info.is_symlink() {
            return Err(Error::other(format!(
                "unexpected target type {}",
                path.display()
            )));
        }
        if info.is_symlink() != link {
            return Ok(true);
        }
        let output = self.command().arg("cat").arg(path).output()?;
        if !output.status.success() {
            return Err(Error::other(format!(
                "cannot render {} ({}): {}",
                path.display(),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        if link {
            Ok(fs::read_link(path)?.as_os_str().as_bytes() != output.stdout.trim_ascii_end())
        } else {
            Ok(fs::read(path)? != output.stdout)
        }
    }
}

fn backup(path: &Path, now: OffsetDateTime) -> io::Result<Vec<PathBuf>> {
    let dir = path
        .parent()
        .ok_or_else(|| Error::other("missing parent"))?;
    let prefix = format!(
        "{}.backup.",
        path.file_name()
            .and_then(|p| p.to_str())
            .ok_or_else(|| Error::other("invalid target"))?
    );
    let format = format_description!("[year][month][day][hour][minute][second]");
    let mut previous = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix(&prefix))
            .is_some_and(|suffix| suffix.len() == 14 && suffix.bytes().all(|b| b.is_ascii_digit()))
        {
            previous.push(entry.path());
        }
    }
    let mut stamp = now;
    let dest = loop {
        let candidate = dir.join(format!(
            "{prefix}{}",
            stamp.format(format).map_err(Error::other)?
        ));
        if !previous.contains(&candidate) {
            break candidate;
        }
        stamp += time::Duration::SECOND;
    };
    if path.is_symlink() {
        symlink(fs::read_link(path)?, &dest)?;
    } else {
        let mut input = File::open(path)?;
        let info = input.metadata()?;
        let mut tmp = NamedTempFile::new_in(dir)?;
        io::copy(&mut input, &mut tmp)?;
        tmp.as_file().set_permissions(fs::Permissions::from_mode(
            info.permissions().mode() & 0o777,
        ))?;
        tmp.as_file()
            .set_times(FileTimes::new().set_modified(info.modified()?))?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(&dest)?;
    }
    File::open(dir)?.sync_all()?;
    eprintln!("backed up {} -> {}", path.display(), dest.display());
    Ok(previous)
}

fn prune(previous: Vec<PathBuf>) -> io::Result<()> {
    for old in previous {
        if fs::symlink_metadata(&old)?.is_dir() {
            match fs::remove_dir(old) {
                Err(e) if e.kind() == ErrorKind::DirectoryNotEmpty => (),
                result => result?,
            }
        } else {
            fs::remove_file(old)?;
        }
    }
    Ok(())
}

impl Transaction {
    pub(super) fn check_files(&self, source: &Path, temporary: bool) -> io::Result<()> {
        self.check()?;
        super::fragments::plan(&self.home, None)?;
        if temporary {
            self.check_temporary_source()?;
        }
        let scratch = tempfile::tempdir()?;
        Source {
            home: &self.home,
            source,
            target: self.target,
            temporary,
            renderer: &self.renderer,
        }
        .drift(&scratch.path().join("state"))?;
        self.check()
    }

    pub fn apply_managed(&self, source: &Path, temporary: bool) -> io::Result<()> {
        self.check()?;
        if self.expected.recorded.is_none() || self.target == Selection::Agent {
            return Err(Error::other(
                "managed files require a reserved human account",
            ));
        }
        let context = Source {
            renderer: &self.renderer,
            home: &self.home,
            source,
            target: self.target,
            temporary,
        };
        let mut targets = Vec::new();
        let state = context.command().args(["state", "dump"]).output()?;
        if !state.status.success() {
            return Err(Error::other("cannot inspect previous chezmoi state"));
        }
        let history: History = serde_json::from_slice(&state.stdout)?;
        for (kind, link) in [("files", false), ("symlinks", true)] {
            for path in context.targets(kind)? {
                let snapshot = Snapshot::read(&path)?;
                let detach = !link && path.is_symlink();
                let save =
                    detach || (context.differs(&path, link)? && !history.unchanged(&path)?);
                targets.push((path, snapshot, save, detach));
            }
        }
        self.check()?;
        let mut previous = Vec::new();
        for (path, snapshot, save, _) in &targets {
            if *save {
                snapshot.check(path)?;
                previous.extend(backup(path, OffsetDateTime::now_utc())?);
            }
        }
        self.check()?;
        for (path, snapshot, _, _) in &targets {
            snapshot.check(path)?;
        }
        // Modify templates read through links. Detach only after every backup is durable.
        for (path, snapshot, _, detach) in targets {
            if detach {
                snapshot.check(&path)?;
                fs::remove_file(path)?;
            }
        }
        if !context
            .command()
            .args(["--force", "apply"])
            .status()?
            .success()
        {
            return Err(Error::other("chezmoi apply failed"));
        }
        self.check()?;
        prune(previous)
    }
}

pub(super) fn renderer(source: &Path) -> io::Result<PathBuf> {
    let version = crate::tool_pin(source, "chezmoi")?;
    let tool = format!("chezmoi@{version}");
    let locate = || {
        Command::new("mise")
            .args(["--no-config", "which", "chezmoi", "--tool", &tool])
            .output()
    };
    let mut output = locate()?;
    if !output.status.success() {
        let status = Command::new("mise")
            .args(["--no-config", "install", &tool])
            .status()?;
        if !status.success() {
            return Err(Error::other(format!(
                "cannot install {tool} through mise ({status})"
            )));
        }
        output = locate()?;
    }
    let path = PathBuf::from(
        String::from_utf8(output.stdout)
            .map_err(Error::other)?
            .trim_end(),
    );
    if !output.status.success() || !path.is_absolute() || !path.is_file() {
        return Err(Error::other(format!("cannot locate {tool}")));
    }
    Ok(path)
}

pub(crate) fn files(home: &Path, mut args: Vec<String>) -> Result<String, (u8, String)> {
    let preview = args[0] == "diff";
    let conflict = |e: Error| (3, e.to_string());
    let state = super::inspect(home).map_err(conflict)?;
    // Only the direct file installer accepts a first-run environment default.
    // Keep the selection in args so the locked transaction parses it too.
    if let [cmd, action] = args.as_slice()
        && cmd == "files"
        && matches!(action.as_str(), "apply" | "diff")
        && state.recorded.is_none()
        && let Some(name) = std::env::var_os("DOTFILES_PROFILE")
    {
        let name = name
            .into_string()
            .map_err(|_| (2, "Invalid profile".to_owned()))?;
        args.extend(["--profile".to_owned(), name]);
    }
    if preview {
        args.insert(0, "plan".into());
    } else if let [_, _, flag, name] = args.as_slice()
        && flag == "--profile"
    {
        let profile: Selection = serde_json::from_value(name.as_str().into())
            .map_err(|_| (2, "Invalid file profile".to_owned()))?;
        args.truncate(2);
        args.extend(
            profile
                .name()
                .replace(' ', " --")
                .split_whitespace()
                .map(String::from),
        );
    }
    if !matches!(
        args.get(1).map(String::as_str),
        Some("apply" | "diff" | "check" | "verify")
    ) || args
        .iter()
        .any(|arg| matches!(arg.as_str(), "--switch-profile" | "--agent-source"))
    {
        return Err((
            2,
            "Usage: dotfiles files apply|diff|check|verify [ROLE | --profile PROFILE]".into(),
        ));
    }
    args[0] = "plan".into();
    let verify = args[1] == "verify";
    if verify {
        args[1] = "check".into();
    }
    let fail = |e: Error| (1, e.to_string());
    let request = super::Request::parse(&args)?;
    let target = request.decide(state)?.target;
    let steps = match target.installation() {
        crate::plan::Installation::AgentRuntime if preview => {
            return crate::agent::run(home, "diff");
        }
        crate::plan::Installation::Human(steps) if state.recorded != Some(Selection::Agent) => {
            steps
        }
        _ => {
            return Err((2, "use dotfiles agent for dedicated accounts".into()));
        }
    };
    let temporary = super::services::omit_updater(&std::env::current_dir().map_err(fail)?, target)
        .map_err(fail)?;
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
    let source = Path::new("chezmoi").canonicalize().map_err(fail)?;
    let binary = renderer(&source).map_err(fail)?;
    if args[1] != "apply" {
        let _lock = super::Lock::acquire(home, std::time::Duration::ZERO).map_err(conflict)?;
        if super::inspect(home).map_err(conflict)? != state {
            return Err((3, "profile changed during preview; retry".into()));
        }
        super::fragments::plan(home, None).map_err(fail)?;
        if temporary {
            super::services::temporary(home).map_err(fail)?;
        }
        let context = Source {
            home,
            source: &source,
            target,
            temporary,
            renderer: &binary,
        };
        let scratch = tempfile::tempdir().map_err(fail)?;
        if verify {
            let status = context
                .command()
                .arg("--persistent-state")
                .arg(scratch.path().join("state"))
                .arg("verify")
                .status()
                .map_err(fail)?;
            if !status.success() {
                return Err((1, "chezmoi verification failed".into()));
            }
            return Ok(format!("Verified files for {}", target.name()));
        }
        if args[1] == "check" {
            context.drift(&scratch.path().join("state")).map_err(fail)?;
            return Ok(format!("Checked files for {}", target.name()));
        }
        if preview {
            eprintln!(
                "Preview excludes switch cleanup. Review docs/profiles.md before changing roles or options."
            );
            println!("Per-user convergence steps for {}:", target.name());
            println!("{}", crate::plan::Step::preview(&steps));
            println!("\nDotfile changes:");
        }
        let status = context
            .command()
            .arg("--persistent-state")
            .arg(scratch.path().join("state"))
            .args(["--force", "apply", "--dry-run", "--verbose"])
            .status()
            .map_err(fail)?;
        if !status.success() {
            return Err((1, "chezmoi preview failed".into()));
        }
        return Ok(format!("Previewed {}", target.name()));
    }
    let mut tx = Transaction::begin(home, &args).map_err(fail)?;
    if tx.expected != state {
        return Err((3, "profile changed during setup; retry".into()));
    }
    tx.install_files(&source, binary, temporary).map_err(fail)?;
    tx.publish().map_err(fail)?;
    let target = tx.target();
    tx.finish().map_err(fail)?;
    Ok(format!("Applied files for {}", target.name()))
}

impl Transaction {
    pub(super) fn render_settings(&self, source: &Path, temporary: bool) -> io::Result<()> {
        self.check()?;
        let dir = self.home.join(".claude");
        let settings = dir.join("settings.json");
        crate::checked(&dir, true)?;
        crate::checked(&settings, false)?;
        let context = Source {
            renderer: &self.renderer,
            home: &self.home,
            source,
            target: self.target,
            temporary,
        };
        if !context
            .command()
            .args(["--force", "apply", "--parent-dirs"])
            .arg(settings)
            .status()?
            .success()
        {
            return Err(Error::other(
                "Cannot render Claude settings after plugin installation",
            ));
        }
        self.check()
    }

    pub(super) fn install_files(
        &mut self,
        source: &Path,
        binary: PathBuf,
        temporary: bool,
    ) -> io::Result<()> {
        self.renderer = binary;
        if temporary {
            self.check_temporary_source()?;
        }
        self.prepare_fragments()?;
        self.cleanup_personal(source)?;
        self.apply_managed(source, temporary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_plugin_render_rejects_a_reintroduced_settings_link() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join(".claude");
        fs::create_dir(&dir).unwrap();
        let settings = dir.join("settings.json");
        fs::write(home.join("local"), "{}").unwrap();
        symlink("../local", &settings).unwrap();
        let mut tx =
            Transaction::begin(home, &["plan", "apply", "base"].map(String::from)).unwrap();
        tx.select_initial().unwrap();
        tx.renderer = "/usr/bin/false".into();
        let error = tx.render_settings(home, false).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("unsafe path: {}", settings.display())
        );
        assert_eq!(fs::read_link(settings).unwrap(), Path::new("../local"));
    }

    #[test]
    fn late_editor_save_invalidates_the_plan() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile");
        let absent = Snapshot::read(&path).unwrap();
        fs::write(&path, "first").unwrap();
        assert!(absent.check(&path).is_err());
        let original = Snapshot::read(&path).unwrap();
        let replacement = dir.path().join("replacement");
        fs::write(&replacement, "later").unwrap();
        fs::rename(replacement, &path).unwrap();
        assert!(original.check(&path).is_err());
    }

    #[test]
    fn staging_keeps_the_live_link_and_skips_occupied_names() {
        let home = tempfile::tempdir().unwrap();
        let link = home.path().join("link");
        symlink("target", &link).unwrap();
        let occupied = home.path().join("link.backup.19700101000000");
        fs::create_dir(&occupied).unwrap();
        let previous = backup(&link, OffsetDateTime::UNIX_EPOCH).unwrap();
        assert!(occupied.is_dir());
        prune(previous).unwrap();
        assert!(!occupied.exists());
        for file in [link, home.path().join("link.backup.19700101000001")] {
            assert_eq!(fs::read_link(file).unwrap(), Path::new("target"));
        }
    }
}
