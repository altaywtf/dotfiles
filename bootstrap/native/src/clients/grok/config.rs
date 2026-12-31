use std::io::{self, Error};
use toml_edit::{Array, DocumentMut, Item, Table, Value};

fn invalid() -> Error {
    Error::other("Invalid Grok configuration: expected TOML tables and string arrays")
}

pub(super) fn native_defaults(source: &str) -> io::Result<String> {
    let mut doc = source.parse::<DocumentMut>().map_err(|_| invalid())?;
    let mut parent = Table::new();
    parent.set_implicit(true);
    let compat = doc.entry("compat").or_insert(Item::Table(parent));
    let inline = compat.is_inline_table();
    let compat = compat
        .as_table_like_mut()
        .ok_or_else(|| Error::other("Expected a table for compat"))?;
    for vendor in ["claude", "cursor", "codex"] {
        let table = compat
            .entry(vendor)
            .or_insert_with(|| {
                if inline {
                    toml_edit::value(toml_edit::InlineTable::new())
                } else {
                    Item::Table(Table::new())
                }
            })
            .as_table_like_mut()
            .ok_or_else(|| Error::other(format!("Expected a table for compat.{vendor}")))?;
        for key in ["skills", "rules", "agents", "mcps", "hooks", "sessions"] {
            if !table
                .entry(key)
                .or_insert(toml_edit::value(false))
                .is_bool()
            {
                return Err(Error::other(format!(
                    "Expected a boolean for compat.{vendor}.{key}"
                )));
            }
        }
    }
    Ok(doc.to_string())
}

fn strings<'a>(table: &'a Table, key: &str) -> io::Result<Vec<&'a str>> {
    let Some(field) = table.get(key) else {
        return Ok(Vec::new());
    };
    field
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|v| v.as_str().ok_or_else(invalid))
        .collect()
}

// Recovery checks what was written, independently of what can be enabled now.
pub(super) fn matches(
    source: &str,
    expected: &super::Managed,
    other: &super::Managed,
) -> io::Result<bool> {
    let doc = source.parse::<DocumentMut>().map_err(|_| invalid())?;
    for (section, key, wanted, previous) in [
        ("plugins", "enabled", expected.names(), other.names()),
        ("paths", "extra_rule_dirs", expected.dirs(), other.dirs()),
    ] {
        let current = match doc.get(section) {
            Some(item) => strings(item.as_table().ok_or_else(invalid)?, key)?,
            None => vec![],
        };
        for value in wanted.iter().chain(&previous) {
            let count = current.iter().filter(|s| **s == value).count();
            if count != usize::from(wanted.contains(value)) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn merge(
    doc: &mut DocumentMut,
    section: &str,
    key: &str,
    old: &[String],
    next: &[String],
) -> io::Result<()> {
    if !doc.contains_key(section) && old.is_empty() && next.is_empty() {
        return Ok(());
    }
    let table = doc
        .entry(section)
        .or_insert(Item::Table(Table::new()))
        .as_table_mut()
        .ok_or_else(invalid)?;
    if section == "plugins" {
        for disabled in strings(table, "disabled")? {
            if next.iter().any(|name| name == disabled) {
                return Err(Error::other(format!("Grok plugin {disabled} is disabled")));
            }
        }
    }
    let current = strings(table, key)?;
    for value in old {
        if current.iter().filter(|s| **s == value).count() != 1 {
            return Err(Error::other(format!(
                "Edited Grok {section}.{key} entry: {value}"
            )));
        }
    }
    for value in next {
        if !old.contains(value) && current.contains(&value.as_str()) {
            return Err(Error::other(format!(
                "Refusing to adopt unmanaged Grok {section}.{key} entry: {value}"
            )));
        }
    }
    if old == next {
        return Ok(());
    }
    let annotated = table.get_key_value(key).is_some_and(|(k, v)| {
        let decor = k.leaf_decor();
        [decor.prefix(), decor.suffix()]
            .into_iter()
            .flatten()
            .any(|s| s.as_str().is_some_and(|s| s.contains('#')))
            || v.to_string().contains('#')
    });
    let array = table
        .entry(key)
        .or_insert(Item::Value(Value::Array(Array::new())))
        .as_array_mut()
        .ok_or_else(invalid)?;
    array.retain(|v| {
        !old.iter()
            .any(|s| v.as_str() == Some(s) && !next.contains(s))
    });
    for value in next.iter().filter(|v| !old.contains(v)) {
        array.push(value.as_str());
    }
    if array.is_empty() && !annotated {
        table.remove(key);
        let decor = table.decor();
        if table.is_empty()
            && ![decor.prefix(), decor.suffix()]
                .into_iter()
                .flatten()
                .any(|s| s.as_str().is_some_and(|s| s.contains('#')))
        {
            doc.remove(section);
        }
    }
    Ok(())
}

pub(super) fn render(
    source: &str,
    previous_names: &[String],
    previous_dirs: &[String],
    names: &[String],
    dirs: &[String],
) -> io::Result<String> {
    let mut doc = source.parse::<DocumentMut>().map_err(|_| invalid())?;
    merge(&mut doc, "plugins", "enabled", previous_names, names)?;
    merge(&mut doc, "paths", "extra_rule_dirs", previous_dirs, dirs)?;
    Ok(doc.to_string())
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
