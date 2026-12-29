//! Read-only audit of the updater installed for a macOS devbox user.
use std::{
    env, fs,
    io::{self, Error, ErrorKind},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};

fn configured_user(path: &Path) -> io::Result<Option<String>> {
    let metadata = match path.symlink_metadata() {
        Ok(info) => info,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !metadata.is_file()
        || metadata.mode() & 0o777 != 0o600
        || metadata.uid() != rustix::process::getuid().as_raw()
    {
        return Err(Error::other(format!(
            "{} must be an owner-controlled file with mode 0600",
            path.display()
        )));
    }
    let contents = fs::read_to_string(path)?;
    Ok(contents.lines().rev().find_map(|line| {
        let raw = line.trim().strip_prefix("DEVBOX_USER=")?;
        Some(
            raw.strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                .unwrap_or(raw)
                .to_owned(),
        )
    }))
}

fn check_updater(
    home: &Path,
    uid: u32,
    user: &str,
    daemons: &Path,
    mut loaded: impl FnMut(&str) -> io::Result<bool>,
    valid_plist: impl FnOnce(&Path) -> io::Result<bool>,
) -> io::Result<String> {
    if user.is_empty()
        || !user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(Error::other("unsupported DEVBOX_USER"));
    }
    let label = format!("local.dotfiles.software-update.{user}");
    let plist = daemons.join(format!("{label}.plist"));
    if plist.is_symlink() || plist.try_exists()? {
        if !valid_plist(&plist)? {
            return Err(Error::other(format!(
                "{label} plist must be root:wheel mode 0644"
            )));
        }
        if !loaded(&format!("system/{label}"))? {
            return Err(Error::other(format!("{label} is not loaded")));
        }
        return Ok(format!("ok {label} loaded"));
    }
    let gui = format!("gui/{uid}/local.dotfiles.software-update");
    if loaded(&gui)? {
        return Ok(format!("ok {gui} loaded"));
    }
    let updates = home.join(".local/state/dotfiles/updates");
    if updates.join("software-update.json").try_exists()?
        && !updates.join("software-update.disabled").try_exists()?
    {
        return Err(Error::other(
            "software updates ran here before, but no updater is loaded; re-enroll it or run mise run maintenance:disable",
        ));
    }
    Ok("ok software updates are not enrolled".into())
}

pub(crate) fn run(home: &Path, args: &[String]) -> Result<String, (u8, String)> {
    match args {
        [flag] if flag == "-h" || flag == "--help" => {
            return Ok("Usage: dotfiles devbox-services".into());
        }
        [] => (),
        _ => return Err((2, "Usage: dotfiles devbox-services".into())),
    }
    if !home.is_absolute() {
        return Err((2, "absolute HOME required".into()));
    }
    if !cfg!(target_os = "macos") {
        return Err((2, "devbox-services requires macOS".into()));
    }
    let path = env::var_os("DEVBOX_CONFIG")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config/dotfiles/devbox.env"));
    let user = configured_user(&path)
        .map_err(|e| (1, e.to_string()))?
        .or_else(|| env::var("DEVBOX_USER").ok().filter(|s| !s.is_empty()))
        .or_else(|| env::var("USER").ok())
        .unwrap_or_default();
    let result = check_updater(
        home,
        rustix::process::getuid().as_raw(),
        &user,
        Path::new("/Library/LaunchDaemons"),
        |service| {
            Ok(Command::new("/bin/launchctl")
                .args(["print", service])
                .output()?
                .status
                .success())
        },
        |plist| {
            let info = plist.symlink_metadata()?;
            Ok(info.is_file()
                && info.uid() == 0
                && info.gid() == 0
                && info.mode() & 0o7777 == 0o644)
        },
    )
    .map_err(|e| (1, e.to_string()))?;
    Ok(format!("{result}\ndevbox verification ok"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn updater_domain_and_opt_out_are_respected() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let updates = root.join(".local/state/dotfiles/updates");
        fs::create_dir_all(&updates)?;
        let system = "system/local.dotfiles.software-update.example";
        let gui = "gui/502/local.dotfiles.software-update";
        let check = |loaded: &str, valid| {
            check_updater(
                root,
                502,
                "example",
                root,
                |service| Ok(service == loaded),
                |_| Ok(valid),
            )
        };
        assert!(check("", false)?.contains("not enrolled"));
        fs::write(updates.join("software-update.json"), "{}")?;
        assert!(
            check("", false)
                .unwrap_err()
                .to_string()
                .contains("no updater is loaded")
        );
        assert!(check(gui, false)?.contains(&format!("{gui} loaded")));
        fs::write(updates.join("software-update.disabled"), "")?;
        assert!(check("", false)?.contains("not enrolled"));
        fs::remove_file(updates.join("software-update.disabled"))?;
        fs::write(
            root.join("local.dotfiles.software-update.example.plist"),
            "",
        )?;
        assert!(check(system, true)?.contains("example loaded"));
        assert!(
            check(gui, true)
                .unwrap_err()
                .to_string()
                .contains("is not loaded")
        );
        assert!(
            check(system, false)
                .unwrap_err()
                .to_string()
                .contains("root:wheel")
        );
        assert!(check_updater(root, 502, "../other", root, |_| panic!(), |_| panic!()).is_err());
        Ok(())
    }

    #[test]
    fn devbox_settings_and_usage_are_checked_before_launchctl() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let path = root.join("devbox.env");
        assert!(configured_user(&path)?.is_none());
        fs::write(&path, "DEVBOX_USER=first\r\nDEVBOX_USER='example'\n")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        assert!(configured_user(&path).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        assert_eq!(configured_user(&path)?.as_deref(), Some("example"));
        let link = root.join("link");
        symlink(path, &link)?;
        assert!(configured_user(&link).is_err());
        assert!(run(root, &["--help".into()]).unwrap().contains("Usage:"));
        assert_eq!(run(root, &["other".into()]).unwrap_err().0, 2);
        Ok(())
    }
}
