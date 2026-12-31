use super::render;
use std::io;
use toml_edit::{DocumentMut, Item, Value};

#[test]
fn inline_compat_settings_keep_explicit_overrides() -> io::Result<()> {
    for src in [
        "[compat]\nclaude = { skills = true }\n",
        "compat = { claude = { skills = true } }\n",
        "compat.claude.skills = true\n",
    ] {
        let out = super::native_defaults(src)?;
        let parsed: toml::Value = toml::from_str(&out).unwrap();
        assert_eq!(parsed["compat"]["claude"]["skills"].as_bool(), Some(true));
        assert_eq!(parsed["compat"]["cursor"]["hooks"].as_bool(), Some(false));
        assert_eq!(super::native_defaults(&out)?, out);
    }
    Ok(())
}

#[test]
fn compat_defaults_preserve_explicit_choices_and_native_servers() -> io::Result<()> {
    let source =
        "[compat.claude]\nskills = true # local\n[mcp_servers.demo]\ncommand = 'example'\n";
    let out = super::native_defaults(source)?;
    assert!(out.contains("skills = true # local") && out.contains("command = 'example'"));
    assert_eq!(super::native_defaults(&out)?, out);
    assert!(super::native_defaults("[compat.cursor]\nhooks = 1").is_err());
    Ok(())
}

fn owned(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn strings(source: &str, section: &str, key: &str) -> Vec<String> {
    let doc: DocumentMut = source.parse().unwrap();
    doc.get(section)
        .and_then(Item::as_table)
        .and_then(|table| table.get(key))
        .and_then(Item::as_value)
        .and_then(Value::as_array)
        .map(|array| {
            array
                .iter()
                .map(|value| value.as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn creates_managed_entries() -> io::Result<()> {
    let out = render(
        "",
        &[],
        &[],
        &owned(&["alpha", "beta"]),
        &owned(&["/rules"]),
    )?;
    assert_eq!(
        strings(&out, "plugins", "enabled"),
        owned(&["alpha", "beta"])
    );
    assert_eq!(
        strings(&out, "paths", "extra_rule_dirs"),
        owned(&["/rules"])
    );
    assert!(out.contains("[plugins]"));
    assert!(out.contains("[paths]"));
    Ok(())
}

#[test]
fn render_is_idempotent() -> io::Result<()> {
    let names = owned(&["alpha"]);
    let dirs = owned(&["/rules"]);
    let first = render("", &[], &[], &names, &dirs)?;
    let second = render(&first, &names, &dirs, &names, &dirs)?;
    assert_eq!(first, second);
    Ok(())
}

#[test]
fn preserves_user_settings_comments_and_entries() -> io::Result<()> {
    let source = r#"# user config
model = "grok-4"

[plugins]
# keep this
enabled = ["user", "old"] # trailing
theme = "dark"

[paths]
extra_rule_dirs = ["/user"]
"#;
    let out = render(
        source,
        &owned(&["old"]),
        &[],
        &owned(&["managed"]),
        &owned(&["/managed"]),
    )?;
    assert!(out.contains("# user config"));
    assert!(out.contains("# keep this"));
    assert!(out.contains("model = \"grok-4\""));
    assert!(out.contains("theme = \"dark\""));
    assert_eq!(
        strings(&out, "plugins", "enabled"),
        owned(&["user", "managed"])
    );
    assert_eq!(
        strings(&out, "paths", "extra_rule_dirs"),
        owned(&["/user", "/managed"])
    );
    Ok(())
}

#[test]
fn removes_managed_entries_cleanly() -> io::Result<()> {
    let names = owned(&["alpha"]);
    let dirs = owned(&["/rules"]);
    let rendered = render("", &[], &[], &names, &dirs)?;
    let removed = render(&rendered, &names, &dirs, &[], &[])?;
    assert_eq!(removed, "");
    Ok(())
}

#[test]
fn removes_only_previous_managed_entries() -> io::Result<()> {
    let source = "[plugins]\nenabled = [\"managed\", \"user\"]\n";
    let out = render(source, &owned(&["managed"]), &[], &[], &[])?;
    assert_eq!(strings(&out, "plugins", "enabled"), owned(&["user"]));
    assert!(!out.contains("managed"));
    Ok(())
}

#[test]
fn replaces_previous_managed_entries() -> io::Result<()> {
    let source = "[plugins]\nenabled = [\"old\", \"user\"]\n";
    let out = render(source, &owned(&["old"]), &[], &owned(&["new"]), &[])?;
    assert_eq!(strings(&out, "plugins", "enabled"), owned(&["user", "new"]));
    assert!(!out.contains("old"));
    Ok(())
}

#[test]
fn keeps_table_with_user_settings_after_removal() -> io::Result<()> {
    let source = "[plugins]\nenabled = [\"alpha\"]\nkeep = true\n";
    let out = render(source, &owned(&["alpha"]), &[], &[], &[])?;
    let doc: DocumentMut = out.parse().unwrap();
    assert!(
        doc.get("plugins")
            .and_then(Item::as_table)
            .is_some_and(|table| !table.contains_key("enabled") && table.contains_key("keep"))
    );
    assert!(out.contains("keep = true"));
    Ok(())
}

#[test]
fn retiring_the_last_rule_directory_keeps_the_users_note() -> io::Result<()> {
    let source = "[paths]\n# personal rules\nextra_rule_dirs = [\"/old\"] # keep\n";
    let out = render(source, &[], &owned(&["/old"]), &[], &[])?;
    assert!(out.contains("# personal rules") && out.contains("# keep"));
    assert!(strings(&out, "paths", "extra_rule_dirs").is_empty());
    Ok(())
}

#[test]
fn keeps_table_comment_on_clean_removal() -> io::Result<()> {
    let source = "# my plugins\n[plugins]\nenabled = [\"alpha\"]\n";
    let out = render(source, &owned(&["alpha"]), &[], &[], &[])?;
    assert!(out.contains("# my plugins"));
    Ok(())
}

#[test]
fn keeps_unrelated_disabled_entries() -> io::Result<()> {
    let source = "[plugins]\ndisabled = [\"other\"]\n";
    let out = render(source, &[], &[], &owned(&["alpha"]), &[])?;
    assert_eq!(strings(&out, "plugins", "disabled"), owned(&["other"]));
    assert_eq!(strings(&out, "plugins", "enabled"), owned(&["alpha"]));
    Ok(())
}

#[test]
fn preserves_multiline_array_comments() -> io::Result<()> {
    let source =
        "[paths]\nextra_rule_dirs = [\n  # managed\n  \"/old\",\n  # user\n  \"/user\",\n]\n";
    let out = render(source, &[], &owned(&["/old"]), &[], &owned(&["/new"]))?;
    assert!(out.contains("# user"));
    assert_eq!(
        strings(&out, "paths", "extra_rule_dirs"),
        owned(&["/user", "/new"])
    );
    Ok(())
}

#[test]
fn leaves_unmanaged_empty_arrays_untouched() -> io::Result<()> {
    let source = "[plugins]\nenabled = []\n";
    let out = render(source, &[], &[], &[], &[])?;
    assert_eq!(out, source);
    Ok(())
}

#[test]
fn rejects_manual_disabled_conflicts() {
    let source = "[plugins]\ndisabled = [\"alpha\"]\n";
    let error = render(source, &[], &[], &owned(&["alpha"]), &[]).unwrap_err();
    assert!(error.to_string().contains("disabled"));

    let source = "[plugins]\nenabled = [\"alpha\"]\ndisabled = [\"alpha\"]\n";
    let error = render(source, &owned(&["alpha"]), &[], &owned(&["alpha"]), &[]).unwrap_err();
    assert!(error.to_string().contains("disabled"));
}

#[test]
fn rejects_edits_to_previous_managed_entries() {
    let source = "[plugins]\nenabled = [\"user\"]\n";
    let error = render(source, &owned(&["alpha"]), &[], &owned(&["alpha"]), &[]).unwrap_err();
    assert!(error.to_string().contains("alpha"));

    let source = "[paths]\nextra_rule_dirs = [\"/other\"]\n";
    let error = render(source, &[], &owned(&["/rules"]), &[], &owned(&["/rules"])).unwrap_err();
    assert!(error.to_string().contains("/rules"));

    let error = render("", &owned(&["alpha"]), &[], &owned(&["alpha"]), &[]).unwrap_err();
    assert!(error.to_string().contains("alpha"));
}

#[test]
fn rejects_duplicate_previous_entries() {
    let source = "[plugins]\nenabled = [\"alpha\", \"alpha\"]\n";
    let error = render(source, &owned(&["alpha"]), &[], &owned(&["alpha"]), &[]).unwrap_err();
    assert!(error.to_string().contains("alpha"));
}

#[test]
fn rejects_adopting_unmanaged_entries() {
    let source = "[plugins]\nenabled = [\"alpha\"]\n";
    let error = render(source, &[], &[], &owned(&["alpha"]), &[]).unwrap_err();
    assert!(error.to_string().contains("adopt"));

    let source = "[paths]\nextra_rule_dirs = [\"/rules\"]\n";
    let error = render(source, &[], &[], &[], &owned(&["/rules"])).unwrap_err();
    assert!(error.to_string().contains("adopt"));
}

#[test]
fn rejects_wrong_types() {
    for source in [
        "plugins = \"nope\"\n",
        "plugins = { enabled = [\"alpha\"] }\n",
        "[plugins]\nenabled = \"alpha\"\n",
        "[plugins]\nenabled = [1]\n",
        "[plugins]\ndisabled = \"alpha\"\n",
        "paths = []\n",
        "[paths]\nextra_rule_dirs = [true]\n",
    ] {
        assert!(
            render(source, &[], &[], &owned(&["alpha"]), &owned(&["/rules"])).is_err(),
            "{source}"
        );
    }
}

#[test]
fn rejects_invalid_toml() {
    assert!(render("[plugins", &[], &[], &[], &[]).is_err());
}
