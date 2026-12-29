use crate::clients::{Reply, capture};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Error, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

const BUNDLE: &str = "net.imput.helium";
const FLAGS: [&str; 2] = ["helium-noise-canvas@2", "helium-noise-audio@2"];
const EXTENSIONS: [&str; 2] = [
    "aeblfdkhhhdcdjpifhhbdiojplfjncoa",
    "mfnicocicmmlkpjnaffgihfjhdgjkdjg",
];

pub(super) fn default_browser() -> io::Result<()> {
    set_schemes(|args| capture(Command::new("duti").args(args), "duti"))
}

fn set_schemes(mut run: impl FnMut(&[&str]) -> io::Result<Reply>) -> io::Result<()> {
    let mut changed = false;
    for scheme in ["http", "https"] {
        // macOS may link both schemes after the first prompt.
        let current = run(&["-d", scheme])?;
        if current.code == Some(0) && current.stdout.trim() == BUNDLE {
            continue;
        }
        let result = run(&["-s", BUNDLE, scheme])?;
        if result.code != Some(0) {
            return Err(Error::other(format!(
                "duti failed to set {scheme}: {}",
                result.stderr.trim()
            )));
        }
        changed = true;
    }
    if changed {
        println!("Requested Helium as the default browser; confirm the macOS prompt");
    }
    Ok(())
}

struct Update {
    path: PathBuf,
    contents: Vec<u8>,
    mode: u32,
}

impl Update {
    fn plan(
        path: PathBuf,
        updates: &mut Vec<Self>,
        edit: fn(&mut Value) -> io::Result<()>,
    ) -> io::Result<()> {
        let (mut data, mode) = if crate::checked(&path, false)? {
            (
                serde_json::from_slice(&fs::read(&path)?)
                    .map_err(|e| Error::other(format!("{}: {e}", path.display())))?,
                path.metadata()?.permissions().mode() & 0o777,
            )
        } else {
            (json!({}), 0o600)
        };
        let original = data.clone();
        edit(&mut data).map_err(|e| Error::other(format!("{}: {e}", path.display())))?;
        if data != original {
            let mut contents = serde_json::to_vec(&data)?;
            contents.push(b'\n');
            updates.push(Self {
                path,
                contents,
                mode,
            });
        }
        Ok(())
    }

    fn publish(self) -> io::Result<()> {
        let parent = self.path.parent().unwrap();
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(&self.contents)?;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(self.mode))?;
        file.persist(self.path)?;
        Ok(())
    }
}

fn section<'a>(value: &'a mut Value, name: &str) -> io::Result<&'a mut Value> {
    let object = value
        .as_object_mut()
        .ok_or_else(|| Error::other("expected an object"))?;
    let child = object.entry(name).or_insert_with(|| json!({}));
    if !child.is_object() {
        return Err(Error::other(format!("{name} must be an object")));
    }
    Ok(child)
}

fn profile(data: &mut Value) -> io::Result<()> {
    section(section(data, "helium")?, "browser")?["layout"] = 2.into();
    Ok(())
}

fn state(data: &mut Value) -> io::Result<()> {
    let browser = section(data, "browser")?;
    let key = "enabled_labs_experiments";
    if browser.get(key).is_none() {
        browser[key] = json!([]);
    }
    let flags = browser[key]
        .as_array_mut()
        .ok_or_else(|| Error::other("enabled_labs_experiments must be an array"))?;
    if !FLAGS.iter().all(|flag| flags.iter().any(|v| v == flag)) {
        flags.retain(|v| {
            !v.as_str().is_some_and(|flag| {
                FLAGS
                    .iter()
                    .any(|name| name.split('@').next() == flag.split('@').next())
            })
        });
        flags.extend(FLAGS.map(Value::from));
    }
    Ok(())
}

fn preferences(root: &Path, status: Option<i32>, skip: bool) -> io::Result<()> {
    match status {
        Some(0) if skip => {
            println!("Deferred Helium preferences; quit Helium and rerun setup");
            return Ok(());
        }
        Some(0) => return Err(Error::other("Quit Helium and rerun setup")),
        Some(1) => (),
        _ => return Err(Error::other("Could not check whether Helium is running")),
    }
    let mut profiles = vec![];
    if crate::checked(root, true)? {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir()
                || matches!(
                    entry.file_name().to_str(),
                    Some("System Profile" | "Guest Profile")
                )
            {
                continue;
            }
            let path = entry.path().join("Preferences");
            if crate::checked(&path, false)? {
                profiles.push(path);
            }
        }
    }
    if profiles.is_empty() {
        crate::checked(&root.join("Default"), true)?;
        profiles.push(root.join("Default/Preferences"));
    }
    let mut updates = vec![];
    for path in profiles {
        Update::plan(path, &mut updates, profile)?;
    }
    Update::plan(root.join("Local State"), &mut updates, state)?;
    let extensions = root.join("External Extensions");
    crate::checked(&extensions, true)?;
    for id in EXTENSIONS {
        Update::plan(
            extensions.join(format!("{id}.json")),
            &mut updates,
            |data| {
                if !data.is_object() {
                    return Err(Error::other("expected an extension object"));
                }
                data["external_update_url"] = "https://services.helium.imput.net/ext".into();
                Ok(())
            },
        )?;
    }
    // Validate the entire profile set before replacing any file.
    for update in updates {
        update.publish()?;
    }
    Ok(())
}

pub(super) fn apply(home: &Path, skip: bool) -> io::Result<()> {
    default_browser()?;
    let uid = rustix::process::getuid().as_raw().to_string();
    let running = capture(
        Command::new("/usr/bin/pgrep").args(["-u", &uid, "-x", "Helium"]),
        "pgrep",
    )?;
    preferences(
        &home.join("Library/Application Support").join(BUNDLE),
        running.code,
        skip,
    )
}

#[cfg(test)]
mod tests;
