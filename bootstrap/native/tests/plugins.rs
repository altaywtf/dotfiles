use dotfiles::{
    catalog::{Category, Overlay, Plugin},
    clients::Clients,
    ownership::{Entry, Harness::*},
};
use serde_json::Value;
use std::{
    fs,
    io::{self, Error},
    os::unix::fs::PermissionsExt,
};

#[test]
fn clients_share_marketplaces_and_recover_confirmed_installs() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let client = |name: &str| -> io::Result<_> {
        let path = dir.join(name);
        fs::write(
            &path,
            r#"#!/bin/sh
set -eu
cd "${0%/*}"
echo "${0##*/} $*" >> calls
case "${0##*/} $*" in
  'claude plugin list --json') echo '[{"id":"existing@kit"}]' ;;
  'codex plugin list --json') echo '{"installed":[{"name":"existing","marketplaceName":"kit"}]}' ;;
  'claude plugin uninstall -y fresh@kit') echo 'not found in installed plugins' >&2; exit 1 ;;
esac
"#,
        )?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        Ok(path)
    };
    let clients = Clients {
        claude: Some(client("claude")?),
        codex: Some(client("codex")?),
        opencode: true,
    };
    let mut category = Category {
        overlay: Overlay::Absent,
        entries: ["existing", "fresh"]
            .map(|name| Entry {
                item: Plugin {
                    name: name.into(),
                    marketplace: "example/kit".into(),
                    marketplace_id: "kit".into(),
                },
                harnesses: vec![Claude, Codex, Opencode],
            })
            .to_vec(),
    };
    let failed = clients.plugins(dir, dir, &category, true, |rules| {
        assert_eq!(rules.len(), 2);
        Err(Error::other("rule conflict"))
    });
    assert_eq!(failed.unwrap_err().to_string(), "rule conflict");
    let lock = dir.join("plugins.lock.json");
    assert!(!lock.exists());
    let calls = fs::read_to_string(dir.join("calls"))?;
    assert_eq!(calls.matches("marketplace add example/kit").count(), 2);
    assert_eq!(
        calls
            .matches("codex plugin marketplace upgrade kit")
            .count(),
        1
    );
    assert_eq!(calls.matches("claude plugin update").count(), 2);
    assert!(calls.contains("codex plugin add fresh@kit"));
    let journal = dir.join("plugins.lock.json.installs");
    let records: Vec<Value> = serde_json::from_slice(&fs::read(&journal)?)?;
    assert_eq!(records.len(), 2);
    assert!(
        records
            .iter()
            .all(|r| r["entry"]["name"] == "fresh" && r["state"] == "installed")
    );
    category.entries.clear();
    clients.plugins(dir, dir, &category, false, |_| Ok(()))?;
    let calls = fs::read_to_string(dir.join("calls"))?;
    assert!(
        calls.ends_with("claude plugin uninstall -y fresh@kit\ncodex plugin remove fresh@kit\n")
    );
    assert!(!calls.contains("remove existing") && !calls.contains("uninstall -y existing"));
    assert!(lock.exists() && !journal.exists());
    fs::write(
        dir.join("claude"),
        "#!/bin/sh\necho 'repository not found: private-detail' >&2\nexit 1\n",
    )?;
    category.entries.push(Entry {
        item: Plugin {
            name: "new".into(),
            marketplace: "example/kit".into(),
            marketplace_id: "kit".into(),
        },
        harnesses: vec![Claude],
    });
    let error = clients
        .plugins(dir, dir, &category, false, |_| {
            Err(Error::other("rule conflict"))
        })
        .unwrap_err()
        .to_string();
    assert!(error.contains("marketplace add example/kit (exit 1): repository not found"));
    assert!(error.contains("install new@kit") && error.contains("rule conflict"));
    assert!(!error.contains("private-detail"));
    Ok(())
}
