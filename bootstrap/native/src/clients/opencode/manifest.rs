use super::read;
use crate::{catalog::name, checked};
use serde_json::{Map, Value, json};
use std::{
    fs,
    io::{self, Error},
    path::Path,
};
use url::Url;

const PLUGIN: &str = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";
const MCP: &str = "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json";

// OpenCode traverses these directories itself after sync.
fn check_tree(dir: &Path) -> io::Result<()> {
    if checked(dir, true)? {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                check_tree(&entry.path())?;
            } else if !kind.is_file() {
                return Err(Error::other("Unsafe OpenCode plugin component"));
            }
        }
    }
    Ok(())
}

pub(in crate::clients) fn load(
    root: &Path,
    expected_name: &str,
    servers: &mut Map<String, Value>,
) -> io::Result<()> {
    let portable = if let Some(text) = read(&root.join("plugin.json"))? {
        let doc: Value = serde_json::from_str(&text)?;
        if doc["$schema"] != PLUGIN
            || doc["name"] != expected_name
            || !name(expected_name)
            || expected_name.len() > 64
            || expected_name.ends_with(['-', '.'])
            || expected_name
                .bytes()
                .any(|b| b == b'_' || b.is_ascii_uppercase())
            || expected_name.contains("--")
            || expected_name.contains("..")
        {
            return Err(Error::other("Invalid OpenCode plugin schema or name"));
        }
        true
    } else {
        false
    };
    check_tree(&root.join("skills"))?;
    check_tree(&root.join("rules"))?;
    let file = if portable { "mcp.json" } else { ".mcp.json" };
    let Some(text) = read(&root.join(file))? else {
        return Ok(());
    };
    let doc: Map<String, Value> = serde_json::from_str(&text)?;
    if portable && (doc.get("$schema").and_then(Value::as_str) != Some(MCP) || doc.len() != 2) {
        return Err(Error::other("Invalid OpenCode plugin mcp.json schema"));
    }
    let entries = doc
        .get("mcpServers")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::other("Invalid OpenCode plugin mcpServers"))?;
    let mut additions = Map::new();
    for (id, entry) in entries {
        let unsupported = || Error::other("Unsupported or duplicate OpenCode server");
        let url = entry["url"].as_str().ok_or_else(unsupported)?;
        if !name(id)
            || servers.contains_key(id)
            || !(entry["type"] == "streamable-http" || !portable && entry["type"] == "http")
            || portable && entry.as_object().is_none_or(|o| o.len() != 2)
            || url.contains(['{', '}'])
            || !Url::parse(url).is_ok_and(|u| {
                u.scheme() == "https"
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.fragment().is_none()
            })
        {
            return Err(unsupported());
        }
        additions.insert(id.clone(), json!({"type":"remote","url":url}));
    }
    servers.extend(additions);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn plugin(root: &Path) -> io::Result<()> {
        fs::write(
            root.join("plugin.json"),
            json!({"$schema":PLUGIN,"name":"demo.kit-1"}).to_string(),
        )
    }

    #[test]
    fn portable_manifest_takes_precedence_even_without_servers() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let mut servers = Map::new();
        fs::write(
            root.join(".mcp.json"),
            r#"{"mcpServers":{"old":{"type":"http","url":"https://example.org"}}}"#,
        )?;
        load(root, "demo.kit-1", &mut servers)?;
        assert!(servers.contains_key("old"));
        servers.clear();
        plugin(root)?;
        assert!(load(root, "other", &mut servers).is_err());
        fs::write(root.join("hooks.json"), "ignored")?;
        load(root, "demo.kit-1", &mut servers)?;
        assert!(servers.is_empty());
        fs::write(
            root.join("mcp.json"),
            json!({"$schema":MCP,"mcpServers":{"demo":{
                "type":"streamable-http","url":"https://example.org/mcp"
            }}})
            .to_string(),
        )?;
        load(root, "demo.kit-1", &mut servers)?;
        assert_eq!(
            servers["demo"],
            json!({"type":"remote","url":"https://example.org/mcp"})
        );
        assert!(load(root, "demo.kit-1", &mut servers).is_err());
        Ok(())
    }

    #[test]
    fn rejects_unsupported_servers_without_partial_import() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        plugin(root)?;
        for entry in [
            json!({"type":"stdio","command":"example"}),
            json!({"type":"http","url":"https://example.org"}),
            json!({"type":"streamable-http","url":"http://example.org"}),
            json!({"type":"streamable-http","url":"https://user@example.org"}),
            json!({"type":"streamable-http","url":"https://example.org/#fragment"}),
            json!({"type":"streamable-http","url":"https://example.org/{env:EXAMPLE}"}),
        ] {
            fs::write(
                root.join("mcp.json"),
                json!({"$schema":MCP,"mcpServers":{
                    "a":{"type":"streamable-http","url":"https://example.org"},
                    "b":entry
                }})
                .to_string(),
            )?;
            let mut servers = Map::new();
            assert!(load(root, "demo.kit-1", &mut servers).is_err());
            assert!(servers.is_empty());
        }
        Ok(())
    }

    #[test]
    fn rejects_links_in_files_and_discovered_directories() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let outside = tmp.path();
        plugin(outside)?;
        for path in [
            "plugin.json",
            "mcp.json",
            ".mcp.json",
            "skills",
            "skills/demo/SKILL.md",
            "rules",
            "rules/demo.md",
        ] {
            let dir = tempfile::tempdir_in(outside)?;
            let root = dir.path();
            if path == "mcp.json" {
                plugin(root)?;
            }
            let link = root.join(path);
            fs::create_dir_all(link.parent().unwrap())?;
            symlink(outside.join(path), link)?;
            assert!(load(root, "demo.kit-1", &mut Map::new()).is_err(), "{path}");
        }
        Ok(())
    }
}
