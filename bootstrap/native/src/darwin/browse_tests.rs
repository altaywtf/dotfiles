use super::*;
use serde_json::json;

const SERVICE: &str = "https://anoma.ly/release/browse/cli/stable.json";
const ARCHIVE: &str = "https://anoma.ly/release/browse/files/x/browse.tgz";

#[test]
fn missing_check_never_downloads_or_creates_files() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    let error =
        install_browse(home.path(), true, |_, _, _| panic!("unexpected download")).unwrap_err();
    assert!(error.to_string().contains("missing"));
    assert_eq!(fs::read_dir(home.path())?.count(), 0);
    Ok(())
}

#[test]
fn working_installation_is_self_updating() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path().join(".local/bin");
    fs::create_dir_all(&dir)?;
    let binary = dir.join("browse");
    fs::write(&binary, "#!/bin/sh\n[ \"$1\" = version ]\n")?;
    fs::set_permissions(binary, fs::Permissions::from_mode(0o755))?;
    for check in [false, true] {
        install_browse(home.path(), check, |_, _, _| panic!("unexpected download"))?;
    }
    Ok(())
}

fn manifest(hash: &str) -> serde_json::Value {
    let item = json!({"url":"/release/browse/files/x/browse.tgz", "sha256":hash});
    json!({"app":"browse", "artifact":"cli", "channel":"stable", "release":{"version":"0.5.1", "targets":{"macos-arm64":item,"macos-x64":item}}})
}

#[test]
fn installs_verified_archive_by_rename_and_cleans_staging() -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let home = tempfile::tempdir()?;
    let root = home.path();
    fs::create_dir_all(root.join("package/bin"))?;
    let script = "#!/bin/sh\n[ \"$1\" = version ]\n";
    fs::write(root.join("package/bin/browse"), script)?;
    let archive = root.join("archive.tgz");
    assert!(
        Command::new("/usr/bin/tar")
            .current_dir(root)
            .arg("-czf")
            .arg(&archive)
            .arg("package/bin/browse")
            .status()?
            .success()
    );
    let hash = hex::encode(Sha256::digest(fs::read(&archive)?));
    let mut requests = vec![];
    let mut staged = None;
    install_browse(root, false, |url, path, timeout| {
        requests.push((url.to_owned(), timeout.to_owned()));
        match url {
            SERVICE => fs::write(path, manifest(&hash).to_string()),
            ARCHIVE => {
                staged = Some(path.parent().unwrap().to_owned());
                fs::copy(&archive, path).map(drop)
            }
            _ => panic!("unexpected download"),
        }
    })?;
    assert_eq!(
        requests,
        [
            (SERVICE.to_string(), "30".into()),
            (ARCHIVE.to_string(), "300".into())
        ]
    );
    let target = root.join(".local/bin/browse");
    assert_eq!(fs::read_to_string(&target)?, script);
    assert_eq!(target.metadata()?.mode() & 0o777, 0o755);
    assert!(!staged.unwrap().exists());
    assert_eq!(fs::read_dir(target.parent().unwrap())?.count(), 1);
    Ok(())
}

#[test]
fn rejects_checksum_target_and_foreign_manifest_before_publication() -> io::Result<()> {
    for fault in ["checksum", "target", "app", "path"] {
        let home = tempfile::tempdir()?;
        let mut doc = manifest(&"a".repeat(64));
        match fault {
            "target" => doc["release"]["targets"] = json!({}),
            "app" => doc["app"] = "other".into(),
            "path" => {
                for build in doc["release"]["targets"]
                    .as_object_mut()
                    .unwrap()
                    .values_mut()
                {
                    build["url"] = "/release/../other.tgz".into();
                }
            }
            _ => (),
        }
        let error = install_browse(home.path(), false, |url, path, _| match url {
            SERVICE => fs::write(path, doc.to_string()),
            ARCHIVE if fault == "checksum" => fs::write(path, "wrong"),
            _ => panic!("unexpected download"),
        })
        .unwrap_err();
        assert!(
            error.to_string().contains(match fault {
                "checksum" => "SHA-256",
                "target" => "no macos-",
                _ => "manifest",
            }),
            "{error}"
        );
        assert_eq!(fs::read_dir(home.path().join(".local/bin"))?.count(), 0);
    }
    Ok(())
}
