use dotfiles::{Selection, Transaction};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

fn begin(home: &Path, args: &str) -> std::io::Result<Transaction> {
    Transaction::begin(
        home,
        &args
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
    )
}

#[test]
fn recovery_before_and_after_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = home.join(".config/dotfiles");
    let marker = dir.join("profile");
    let pending = dir.join("profile.pending");
    let lock = home.join(".dotfiles-profile.lock");
    let initial = "plan apply base";
    let switch = "plan apply devbox --personal --switch-profile";
    assert!(begin(home, "plan diff").is_err());
    assert!(!lock.exists());
    let mut install = begin(home, initial).unwrap();
    assert!(begin(home, initial).is_err());
    assert!(install.delegate("apply").is_err());
    install.select_initial().unwrap();
    assert_eq!(fs::metadata(&marker).unwrap().mode() & 0o777, 0o600);
    assert_eq!(fs::read_to_string(&marker).unwrap(), "base\n");
    drop(install);
    for publish in [false, true] {
        let mut tx = begin(home, switch).unwrap();
        assert_eq!(tx.target(), Selection::DevboxPersonal);
        tx.select_initial().unwrap();
        assert_eq!(fs::read_to_string(&marker).unwrap(), "base\n");
        assert!(tx.delegate("sync").is_err());
        let id = tx.delegate("apply").unwrap();
        assert_eq!(
            fs::read_to_string(lock.join("step")).unwrap(),
            format!("{id}:apply:devbox personal")
        );
        if publish {
            tx.publish().unwrap();
        }
        drop(tx);
        assert!(!lock.exists());
        assert!(pending.exists());
        assert!(begin(home, initial).is_err());
        assert!(begin(home, "plan maintain").is_err());
        assert!(begin(home, "plan apply devbox --personal").is_err());
    }
    let mut tx = begin(home, switch).unwrap();
    tx.publish().unwrap();
    let sync = tx.delegate("sync").unwrap();
    assert_eq!(
        fs::read_to_string(lock.join("step")).unwrap(),
        format!("{sync}:sync:devbox personal")
    );
    tx.finish().unwrap();
    assert!(!pending.exists() && !lock.exists());
    assert_eq!(fs::read_to_string(marker).unwrap(), "devbox personal\n");
}

#[test]
fn changed_state_stops_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let mut tx = begin(home, "plan apply base").unwrap();
    tx.select_initial().unwrap();
    let marker = home.join(".config/dotfiles/profile");
    fs::write(&marker, "devbox\n").unwrap();
    assert!(tx.publish().is_err());
    assert!(tx.finish().is_err());
    assert_eq!(fs::read_to_string(marker).unwrap(), "devbox\n");
}

#[test]
fn only_a_proven_dead_owner_is_reclaimed() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let lock = home.join(".dotfiles-profile.lock");
    let args = "plan apply base";
    let tx = begin(home, args).unwrap();
    let owner = lock.join("owner.json");
    fs::write(&owner, b"{}").unwrap();
    drop(tx);
    assert!(begin(home, args).is_err());
    fs::write(&owner, br#"{"pid":1,"bootTime":0}"#).unwrap();
    fs::write(lock.join(".tmp-unpublished-step"), b"partial").unwrap();
    drop(begin(home, args).unwrap());
    assert!(!lock.exists());
    drop(begin(home, args).unwrap());
}
