use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

pub type Registry = BTreeMap<String, Value>;
const REGULAR: &str = "OpenMono Nerd Regular (TrueType)";
const STYLES: [&str; 4] = ["Regular", "Bold", "Italic", "Bold Italic"];

pub trait Installer {
    fn invoke(&self, local: &Path, check: bool) -> Result<(), String>;
    fn fonts(&self) -> Registry;
    fn remove_regular(&self, expected: &Path);
}

fn font_path(local: &Path, style: &str) -> PathBuf {
    local
        .join("Microsoft")
        .join("Windows")
        .join("Fonts")
        .join(format!("OpenMonoNerd-{}.ttf", style.replace(' ', "")))
}

fn fragment(local: &Path) -> PathBuf {
    local.join("Microsoft/Windows Terminal/Fragments/Dotfiles/terminal.json")
}

fn seed(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn snapshot(files: &[PathBuf]) -> Vec<([u8; 32], SystemTime)> {
    files
        .iter()
        .map(|file| {
            let digest = Sha256::digest(fs::read(file).unwrap()).into();
            let modified = fs::metadata(file).unwrap().modified().unwrap();
            (digest, modified)
        })
        .collect()
}

pub fn verify(installer: &impl Installer, root: &Path) {
    let local = root.join("clean");
    let drift = root.join("drift");
    assert!(!local.try_exists().unwrap() && !drift.try_exists().unwrap());
    let before = installer.fonts();
    let mut expected = before.clone();
    for style in STYLES {
        let label = format!("OpenMono Nerd {style} (TrueType)");
        assert!(
            !before.keys().any(|name| name.eq_ignore_ascii_case(&label)),
            "Expected clean registrations"
        );
        expected.insert(
            label,
            json!({"kind":"String","value":font_path(&local,style)}),
        );
    }

    // A registered font can be locked. Plant corruption before the first apply.
    let text = include_str!("../../src/terminal.json.tmpl")
        .replace("\r\n", "\n")
        .replace("@NAME@", "my-terminal");
    let corrupt = [fragment(&drift), font_path(&drift, "Bold")];
    seed(&corrupt[0], text.as_bytes());
    seed(&corrupt[1], b"synthetic drift");
    let unchanged = snapshot(&corrupt);
    for check in [true, false] {
        let error = installer.invoke(&drift, check).unwrap_err();
        assert!(error.contains("failed SHA-256 verification"), "{error}");
        assert_eq!(snapshot(&corrupt), unchanged);
        assert!(
            installer.fonts() == before,
            "Drift probe changed registrations"
        );
    }

    let personal = [
        local.join("Microsoft/Windows Terminal/settings.json"),
        local.join("Microsoft/Windows Terminal/Fragments/Personal/other.json"),
    ];
    seed(
        &personal[0],
        b"{\"defaultProfile\":\"custom\"} // personal\r\n",
    );
    seed(&personal[1], b"{\"profiles\":[]}\n");
    let original = snapshot(&personal);
    installer.invoke(&local, false).unwrap();
    assert_eq!(snapshot(&personal), original);
    assert_eq!(fs::read_to_string(fragment(&local)).unwrap(), text);
    assert!(
        installer.fonts() == expected,
        "Unexpected initial registrations"
    );
    let mut files = personal.to_vec();
    files.push(fragment(&local));
    files.extend(STYLES.map(|style| font_path(&local, style)));
    let installed = snapshot(&files);
    for check in [true, false, true] {
        installer.invoke(&local, check).unwrap();
        assert_eq!(snapshot(&files), installed);
        assert!(
            installer.fonts() == expected,
            "Repeat changed registrations"
        );
    }

    installer.remove_regular(&font_path(&local, "Regular"));
    let mut missing = expected.clone();
    missing.remove(REGULAR).unwrap();
    assert!(
        installer.fonts() == missing,
        "Expected exactly one missing registration"
    );
    let error = installer.invoke(&local, true).unwrap_err();
    assert_eq!(error, format!("Missing registration: {REGULAR}"));
    assert!(installer.fonts() == missing, "Check changed registrations");
    assert_eq!(snapshot(&files), installed);
    for check in [false, true] {
        installer.invoke(&local, check).unwrap();
        assert!(
            installer.fonts() == expected,
            "Registration repair mismatch"
        );
        assert_eq!(snapshot(&files), installed);
    }
}
