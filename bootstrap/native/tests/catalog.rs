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

fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let agents = tmp.path().join("agents");
    fs::create_dir(&agents).unwrap();
    fs::write(
        agents.join("layers.json"),
        r#"{"base":{},"devbox":{},"workstation":{},"personal":{}}"#,
    )
    .unwrap();
    tmp
}

fn rejected(home: &std::path::Path, reason: &str) {
    let error = load(home, home, Base)
        .err()
        .expect("catalog accepted")
        .to_string();
    assert!(error.contains(reason), "expected {reason}, got {error}");
    assert!(!error.contains("private-value"));
}

#[test]
fn local_overlay_requires_a_private_regular_file_and_known_fields() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let tmp = fixture();
    let home = tmp.path();
    let local = home.join("agents/local.json");
    for (input, reason) in [
        ("{", "invalid JSON"),
        ("[]", "expected an object"),
        (
            r#"{"agents":"private-value"}"#,
            "unsupported keys; expected mcps, plugins",
        ),
    ] {
        fs::write(&local, input).unwrap();
        rejected(home, reason);
    }
    fs::remove_file(&local).unwrap();
    let other = home.join("other.json");
    fs::write(&other, "{}").unwrap();
    symlink(&other, &local).unwrap();
    rejected(home, "unsafe path");
    fs::remove_file(&local).unwrap();
    fs::write(&local, "{}").unwrap();
    for mode in [0o620, 0o602] {
        fs::set_permissions(&local, fs::Permissions::from_mode(mode)).unwrap();
        rejected(home, "unsafe path");
    }
    fs::set_permissions(&local, fs::Permissions::from_mode(0o600)).unwrap();
    let c = load(home, home, Base).unwrap();
    assert_eq!(
        (c.plugins.overlay, c.mcps.overlay),
        (Overlay::Preserve, Overlay::Preserve)
    );
    fs::write(&local, r#"{"plugins":[],"mcps":[],"skills":[]}"#).unwrap();
    let c = load(home, home, Base).unwrap();
    assert_eq!(
        (c.plugins.overlay, c.mcps.overlay),
        (Overlay::Replace(vec![]), Overlay::Replace(vec![]))
    );
}

#[test]
fn tracked_plugins_and_paper_follow_profile_selection() {
    let tmp = fixture();
    let home = tmp.path();
    fs::write(
        home.join("agents/layers.json"),
        include_bytes!("../../../agents/layers.json"),
    )
    .unwrap();
    for profile in [
        Base,
        BasePersonal,
        Devbox,
        DevboxManaged,
        DevboxPersonal,
        Workstation,
        WorkstationPersonal,
    ] {
        let c = load(home, home, profile).unwrap();
        assert!(c.mcps.entries.iter().all(|e| e.item.name != "paper"));
        let ops = c
            .plugins
            .entries
            .iter()
            .filter(|e| e.item.name == "ops")
            .map(|e| e.item.marketplace_id.as_str())
            .collect::<Vec<_>>();
        let personal = matches!(profile, BasePersonal | DevboxPersonal | WorkstationPersonal);
        assert_eq!(
            ops,
            if personal {
                vec!["altay-personal"]
            } else {
                vec![]
            }
        );
        let shared = c
            .plugins
            .entries
            .iter()
            .filter(|e| matches!(e.item.name.as_str(), "ffss" | "taste"))
            .collect::<Vec<_>>();
        assert_eq!(shared.len(), 1);
        assert_eq!(shared[0].item.key(), "ffss@altaywtf-ffss");
        assert_eq!(shared[0].item.marketplace, "altaywtf/ffss");
        assert_eq!(
            shared[0].harnesses,
            [
                Harness::Claude,
                Harness::Codex,
                Harness::Opencode,
                Harness::Grok
            ]
        );
    }
    assert!(
        load(home, home, Agent)
            .err()
            .unwrap()
            .to_string()
            .contains("do not manage")
    );
}

#[test]
fn unselected_layers_still_require_valid_sections() {
    let tmp = fixture();
    let home = tmp.path();
    for (extra, reason) in [
        (json!({}), "personal: Missing key"),
        (json!({"personal":null}), "personal: expected an object"),
        (json!({"personal":{},"unknown":{}}), "unsupported layers"),
        (
            json!({"personal":{"typo":[]}}),
            "personal: unsupported keys",
        ),
        (
            json!({"personal":{"plugins":null}}),
            "personal: plugins: expected an array",
        ),
        (
            json!({"personal":{"skills":[]}}),
            "personal: unsupported keys",
        ),
        (
            json!({"personal":{"mcps":[{"name":"test","url":"http://example.org"}]}}),
            "personal: mcps: test url must use https",
        ),
    ] {
        let mut document = json!({"base":{},"workstation":{},"devbox":{}});
        document
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        fs::write(home.join("agents/layers.json"), document.to_string()).unwrap();
        rejected(home, reason);
    }
}

#[test]
fn malformed_mcp_entries_explain_the_invalid_field_without_values() {
    let tmp = fixture();
    let home = tmp.path();
    let server = json!({"name":"one","url":"https://example.org/mcp"});
    let helper = json!({"headersHelper":"/bin/helper","harnesses":["claude"],"oauth":{"clientId":"test","callbackPort":8080}});
    for (fields, reason) in [
        (json!({"url":"http://example.org"}), "url must use https"),
        (json!({"url":"not-a-url"}), "url is not a URL"),
        (json!({"name":"../escape"}), "expected safe MCP name"),
        (json!({"name":"__proto__"}), "expected safe MCP name"),
        (
            json!({"harnesses":["windsurf"]}),
            "harnesses must be a unique",
        ),
        (
            json!({"headersHelper":"/bin/helper"}),
            "headersHelper needs harnesses",
        ),
        (
            json!({"headersHelper":"bin/helper","harnesses":["claude"]}),
            "headersHelper must be an absolute or ~/ path",
        ),
        (
            json!({"oauth":{"clientId":"a b","callbackPort":8080}}),
            "oauth clientId must match",
        ),
        (
            json!({"oauth":{"clientId":"test","callbackPort":80}}),
            "oauth callbackPort must be an integer from 1024 to 65535",
        ),
        (
            json!({"oauth":{"clientId":"test","callbackPort":65536}}),
            "oauth callbackPort must be an integer from 1024 to 65535",
        ),
        (
            json!({"oauth":{"clientId":"test","callbackPort":8080.5}}),
            "oauth callbackPort must be an integer from 1024 to 65535",
        ),
        (
            json!({"oauth":{"clientId":"test","callbackPort":8080,"clientSecret":"private-value"}}),
            "oauth has unsupported keys",
        ),
        (json!({"oauth":"private-value"}), "oauth must be an object"),
        (helper, "cannot set both oauth and headersHelper"),
    ] {
        let mut row = server.clone();
        row.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        fs::write(
            home.join("agents/layers.json"),
            json!({"base":{"mcps":[row]},"devbox":{},"workstation":{},"personal":{}}).to_string(),
        )
        .unwrap();
        rejected(home, reason);
    }
    fs::write(
        home.join("agents/layers.json"),
        json!({"base":{"mcps":[server,server]},"devbox":{},"workstation":{},"personal":{}})
            .to_string(),
    )
    .unwrap();
    rejected(home, "one is defined more than once");
}

#[test]
fn identical_servers_collapse_and_local_servers_append_without_shadowing() {
    let tmp = fixture();
    let home = tmp.path();
    let shared = json!({"name":"shared","url":"https://example.org"});
    let conflict = json!({"name":"shared","url":"https://other.example.org"});
    let layers = home.join("agents/layers.json");
    let local = home.join("agents/local.json");
    let mut doc = json!({"base":{"mcps":[shared]},"personal":{"mcps":[conflict]},"workstation":{},"devbox":{}});
    fs::write(&layers, doc.to_string()).unwrap();
    assert!(
        load(home, home, WorkstationPersonal)
            .err()
            .unwrap()
            .to_string()
            .contains("shared is defined more than once")
    );
    doc["personal"]["mcps"][0] = shared;
    fs::write(&layers, doc.to_string()).unwrap();
    let c = load(home, home, WorkstationPersonal).unwrap();
    assert_eq!(c.mcps.entries.len(), 1);
    fs::write(
        &local,
        r#"{"mcps":[{"name":"local","url":"https://local.example.org","harnesses":["claude"]}]}"#,
    )
    .unwrap();
    let c = load(home, home, Base).unwrap();
    assert_eq!(c.mcps.overlay, Overlay::Replace(vec!["local".into()]));
    assert_eq!(
        c.mcps
            .entries
            .iter()
            .map(|e| (e.item.key(), e.harnesses.clone()))
            .collect::<Vec<_>>(),
        [
            ("shared".into(), vec![Harness::Claude, Harness::Codex]),
            ("local".into(), vec![Harness::Claude])
        ]
    );
    fs::write(&local, json!({"mcps":[conflict]}).to_string()).unwrap();
    rejected(home, "shared is defined more than once");
    fs::write(
        &local,
        r#"{"mcps":[{"name":"local","url":"http://example.org"}]}"#,
    )
    .unwrap();
    rejected(home, "agents/local.json: local url must use https");
}

#[test]
fn grok_is_explicit_for_plugins_and_rejected_for_mcps() {
    let tmp = fixture();
    let home = tmp.path();
    let layers = home.join("agents/layers.json");
    let local = home.join("agents/local.json");
    let plugin = |name: &str, harnesses: Option<Vec<&str>>| {
        let mut row = json!({"marketplace":"fixture/kit","name":name});
        if let Some(harnesses) = harnesses {
            row["harnesses"] = json!(harnesses);
        }
        row
    };
    fs::write(
        &layers,
        json!({
            "base":{"plugins":[
                plugin("grok", Some(vec!["grok"])),
                plugin("default", None),
                plugin("all", Some(vec!["grok","opencode","codex","claude"]))
            ]},
            "devbox":{},
            "workstation":{},
            "personal":{}
        })
        .to_string(),
    )
    .unwrap();
    let c = load(home, home, Base).unwrap();
    assert_eq!(c.plugins.entries[0].harnesses, [Harness::Grok]);
    assert_eq!(
        c.plugins.entries[1].harnesses,
        [Harness::Claude, Harness::Codex, Harness::Opencode]
    );
    assert_eq!(
        c.plugins.entries[2].harnesses,
        [
            Harness::Claude,
            Harness::Codex,
            Harness::Opencode,
            Harness::Grok
        ]
    );
    fs::write(
        &local,
        json!({"plugins":[plugin("local-grok", Some(vec!["grok"]))]}).to_string(),
    )
    .unwrap();
    let c = load(home, home, Base).unwrap();
    assert_eq!(c.plugins.entries[3].harnesses, [Harness::Grok]);
    fs::remove_file(&local).unwrap();
    let mcp = json!({"name":"work","url":"https://example.org","harnesses":["grok"]});
    fs::write(
        &layers,
        json!({"base":{"mcps":[mcp.clone()]},"devbox":{},"workstation":{},"personal":{}})
            .to_string(),
    )
    .unwrap();
    rejected(home, "harnesses must be a unique");
    fs::write(
        &layers,
        r#"{"base":{},"devbox":{},"workstation":{},"personal":{}}"#,
    )
    .unwrap();
    fs::write(&local, json!({"mcps":[mcp]}).to_string()).unwrap();
    rejected(home, "harnesses must be a unique");
}

#[test]
fn plugin_sources_require_safe_names_and_explicit_ids_outside_shorthand() {
    let tmp = fixture();
    let home = tmp.path();
    let local = home.join("agents/local.json");
    for source in [
        "fixture/renamed",
        "https://git.example.org/owner/market.git",
        "ssh://git@git.example.org/owner/market.git",
        "git@git.example.org:owner/market.git",
        "/srv/fixture/market",
    ] {
        fs::write(
            &local,
            json!({"plugins":[{"marketplace":source,"marketplaceId":"market","name":"one"}]})
                .to_string(),
        )
        .unwrap();
        let c = load(home, home, Base).unwrap();
        assert_eq!(c.plugins.entries.len(), 1);
        let entry = &c.plugins.entries[0];
        assert_eq!(entry.item.marketplace, source);
        assert_eq!(entry.item.key(), "one@market");
        assert_eq!(
            entry.harnesses,
            [Harness::Claude, Harness::Codex, Harness::Opencode]
        );
    }
    let bad = "expected a marketplace source and a safe plugin name";
    for (row, reason) in [
        (json!({"marketplace":"fixture","name":"one"}), bad),
        (
            json!({"marketplace":"fixture/market","name":"../escape"}),
            bad,
        ),
        (
            json!({"marketplace":"https://user:private-value@git.example.org/m.git","name":"one","marketplaceId":"m"}), // trufflehog:ignore
            bad,
        ),
        (json!({"marketplace":"./market","name":"one"}), bad),
        (
            json!({"marketplace":"https://git.example.org/m.git","name":"one"}),
            "needs a marketplaceId",
        ),
        (
            json!({"marketplace":"fixture/constructor","name":"one"}),
            "marketplaceId must be a safe name",
        ),
        (
            json!({"marketplace":"f/m","name":"one","harnesses":["windsurf"]}),
            "harnesses must be a unique",
        ),
        (
            json!({"marketplace":"f/m","name":"one","harnesses":["claude","claude"]}),
            "harnesses must be a unique",
        ),
        (
            json!({"marketplace":"f/m","name":"one","harnesses":[]}),
            "harnesses must be a unique",
        ),
    ] {
        fs::write(&local, json!({"plugins":[row]}).to_string()).unwrap();
        rejected(home, reason);
    }
}
