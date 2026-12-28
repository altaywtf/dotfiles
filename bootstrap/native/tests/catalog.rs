use dotfiles::{
    Selection::*,
    catalog::{Overlay, load},
    ownership::{Harness, Identity},
};
use serde_json::json;
use std::fs;

#[test]
fn selected_layers_and_explicit_local_ownership() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let agents = home.join("agents");
    fs::create_dir(&agents).unwrap();
    let layer = |name: &str| json!({"plugins":[{"name":name,"marketplace":"example/kit"}]});
    let catalog = json!({"base":layer("base"),"devbox":layer("devbox"),"workstation":layer("workstation"),"personal":layer("personal")});
    fs::write(agents.join("layers.json"), catalog.to_string()).unwrap();
    fs::create_dir_all(home.join(".paper/bin")).unwrap();
    fs::write(home.join(".paper/bin/paper"), "").unwrap();
    for (profile, names) in [
        (Base, "base"),
        (BasePersonal, "base personal"),
        (Devbox, "base devbox"),
        (DevboxManaged, "base devbox"),
        (DevboxPersonal, "base devbox personal"),
        (Workstation, "base workstation"),
        (WorkstationPersonal, "base workstation personal"),
    ] {
        let c = load(home, home, profile).unwrap();
        assert_eq!(
            c.plugins
                .entries
                .iter()
                .map(|e| e.item.name.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            names
        );
        assert_eq!(
            c.mcps.entries.len(),
            usize::from(names.contains("personal"))
        );
        assert_eq!(c.plugins.overlay, Overlay::Absent);
        assert_eq!(c.plugins.entries[0].item.key(), "base@kit");
        assert_eq!(
            c.plugins.entries[0].harnesses,
            [Harness::Claude, Harness::Codex, Harness::Opencode]
        );
    }
    assert!(load(home, home, Agent).is_err());
    let local = agents.join("local.json");
    fs::write(&local, r#"{"plugins":[]}"#).unwrap();
    let c = load(home, home, Base).unwrap();
    assert_eq!(c.plugins.overlay, Overlay::Replace(vec![]));
    assert_eq!(c.mcps.overlay, Overlay::Preserve);
    fs::write(&local,r#"{"mcps":[{"name":"work","url":"https://example.org","harnesses":["claude"],"headersHelper":"~/bin/helper"}]}"#).unwrap();
    assert_eq!(
        load(home, home, Base).unwrap().mcps.overlay,
        Overlay::Replace(vec!["work".into()])
    );
    for accepted in [
        json!({"plugins":[{"name":"tool","marketplace":"constructor/kit"}]}),
        json!({"plugins":[{"name":"tool","marketplace":"example/constructor","marketplaceId":"kit"}]}),
        json!({"mcps":[{"name":"work","url":"https://example.org","note":"kept"}]}),
    ] {
        fs::write(&local, accepted.to_string()).unwrap();
        load(home, home, Base).unwrap();
    }
    for invalid in [
        json!({"plugins":[{"name":"tool","marketplace":"example/constructor"}]}),
        json!({"mcps":[{"name":"work","url":"https://example.org","oauth":{"clientId":"test","callbackPort":1234,"extra":true}}]}),
        json!({"plugins":null}),
        json!({"mcps":[{"name":"bad","url":"http://example.org"}]}),
        json!({"mcps":[{"name":"bad","url":"https://example.org","headersHelper":"/bin/helper"}]}),
        json!({"plugins":[{"name":"bad","marketplace":"https://user@example.org","marketplaceId":"kit"}]}),
        json!({"plugins":[{"name":"bad","marketplace":"example/kit","harnesses":["claude","claude"]}]}),
        json!({"unknown":[]}),
    ] {
        let mut bad = catalog.clone();
        bad["personal"] = invalid.clone();
        fs::write(agents.join("layers.json"), bad.to_string()).unwrap();
        assert!(load(home, home, Base).is_err());
        fs::write(agents.join("layers.json"), catalog.to_string()).unwrap();
        fs::write(&local, invalid.to_string()).unwrap();
        assert!(load(home, home, Base).is_err());
        fs::remove_file(&local).unwrap();
    }
}
