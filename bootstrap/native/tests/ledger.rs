use dotfiles::{
    catalog::{Overlay, Plugin},
    ownership::{
        Entry,
        Harness::*,
        journal::Presence,
        ledger::{Ledger, Mcp},
    },
};
use serde_json::{Value, json};

#[test]
fn unavailable_owner_keeps_its_entries_without_blocking_cleanup() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let owner = dir.path().join("loop");
    std::os::unix::fs::symlink(&owner, &owner)?;
    assert!(owner.try_exists().is_err());
    let path = dir.path().join("mcps.lock.json");
    let doc = json!({"version":1,"overlays":{(owner.to_str().unwrap()):["work"]},"mcps":[{"name":"work","harnesses":["claude"]},{"name":"old","harnesses":["claude"]}]});
    fs::write(&path, doc.to_string())?;
    let ledger = Ledger::<Mcp>::open(dir.path(), dir.path(), &[], &Overlay::Absent, &[Claude])?;
    let mut deleted = Vec::new();
    ledger.reconcile(
        |_| Ok(()),
        |item, _| {
            deleted.push(item.name.clone());
            Ok(())
        },
    )?;
    assert_eq!(deleted, ["old"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(path)?)?["overlays"],
        doc["overlays"]
    );
    Ok(())
}
use std::{
    fs,
    io::{self, Error},
};

fn server() -> Mcp {
    Mcp {
        name: "work".into(),
    }
}

#[test]
fn failed_apply_and_cross_checkout_recovery() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let a = tempfile::tempdir()?;
    let b = tempfile::tempdir()?;
    let path = dir.path().join("mcps.lock.json");
    let journal = dir.path().join("mcps.lock.json.installs");
    let selected = [Entry {
        item: server(),
        harnesses: vec![Claude, Codex],
    }];
    let local = Overlay::Replace(vec!["work".into()]);
    let start = Ledger::open(dir.path(), a.path(), &selected, &local, &[Claude, Codex])?;
    let failed = start.reconcile(
        |l| {
            l.install(server(), Claude, Presence::Absent, || Ok(()))?;
            l.install(server(), Codex, Presence::Absent, || {
                Err(Error::other("interrupted"))
            })
        },
        |_, _| panic!(),
    );
    assert!(failed.is_err());
    assert!(!path.exists() && journal.exists());
    let retry = Ledger::<Mcp>::open(
        dir.path(),
        b.path(),
        &[],
        &Overlay::Absent,
        &[Claude, Codex],
    )?;
    assert_eq!(retry.retained()[0].harnesses, [Claude]);
    retry.reconcile(|_| Ok(()), |_, _| panic!())?;
    assert!(!journal.exists());
    let saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(
        saved["overlays"][a.path().canonicalize()?.to_str().unwrap()],
        json!(["work"])
    );
    assert_eq!(
        saved["mcps"],
        json!([{"name":"work","harnesses":["claude"]}])
    );
    let open =
        |overlay, clients: &[_]| Ledger::<Mcp>::open(dir.path(), a.path(), &[], &overlay, clients);
    open(Overlay::Preserve, &[Claude])?.reconcile(|_| Ok(()), |_, _| panic!())?;
    open(Overlay::Replace(vec![]), &[Codex])?.reconcile(|_| Ok(()), |_, _| panic!())?;
    let before = fs::read(&path)?;
    assert!(
        open(Overlay::Absent, &[Claude])?
            .reconcile(|_| Ok(()), |_, _| Err(Error::other("busy")))
            .is_err()
    );
    assert_eq!(fs::read(&path)?, before);
    let mut removed = vec![];
    open(Overlay::Absent, &[Claude, Codex])?.reconcile(
        |_| Ok(()),
        |item, h| {
            removed.push((item.name.clone(), h));
            Ok(())
        },
    )?;
    assert_eq!(removed, [("work".to_string(), Claude)]);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(path)?)?,
        json!({"version":1,"mcps":[]})
    );
    Ok(())
}

#[test]
fn unavailable_clients_do_not_initialize_and_invalid_locks_stop_cleanup() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("mcps.lock.json");
    let open = || Ledger::<Mcp>::open(dir.path(), dir.path(), &[], &Overlay::Absent, &[Opencode]);
    open()?.reconcile(|_| Ok(()), |_, _| panic!())?;
    assert!(!path.exists());
    for bad in [
        json!({"version":2,"mcps":[]}),
        json!({"version":1,"mcps":[{"name":"--bad","harnesses":["claude"]}]}),
        json!({"version":1,"mcps":[{"name":"work","harnesses":["grok"]}]}),
        json!({"version":1,"mcps":[],"overlays":{"relative":[]}}),
    ] {
        fs::write(&path, bad.to_string())?;
        assert!(open().is_err());
    }
    Ok(())
}

#[test]
fn grok_plugin_locks_and_journals_are_valid_but_mcp_journals_reject_grok() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let plugin = Plugin {
        name: "work".into(),
        marketplace: "example/kit".into(),
        marketplace_id: "kit".into(),
    };
    let selected = [Entry {
        item: plugin.clone(),
        harnesses: vec![Grok],
    }];
    let lock = dir.path().join("plugins.lock.json");
    let journal = dir.path().join("plugins.lock.json.installs");
    let record = json!([{
        "state":"installed",
        "entry":{
            "name":"work",
            "marketplace":"example/kit",
            "marketplaceId":"kit",
            "harnesses":["grok"]
        }
    }]);
    fs::write(&journal, record.to_string())?;
    let ledger =
        Ledger::<Plugin>::open(dir.path(), dir.path(), &selected, &Overlay::Absent, &[Grok])?;
    ledger.reconcile(|_| Ok(()), |_, _| panic!())?;
    assert!(!journal.exists());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&lock)?)?["plugins"],
        json!([{
            "name":"work",
            "marketplace":"example/kit",
            "marketplaceId":"kit",
            "harnesses":["grok"]
        }])
    );
    let mcp_journal = dir.path().join("mcps.lock.json.installs");
    fs::write(
        &mcp_journal,
        json!([{
            "state":"installed",
            "entry":{"name":"work","harnesses":["grok"]}
        }])
        .to_string(),
    )?;
    assert!(Ledger::<Mcp>::open(dir.path(), dir.path(), &[], &Overlay::Absent, &[Grok]).is_err());
    assert_eq!(
        fs::read_to_string(&mcp_journal)?,
        json!([{
            "state":"installed",
            "entry":{"name":"work","harnesses":["grok"]}
        }])
        .to_string()
    );
    Ok(())
}
