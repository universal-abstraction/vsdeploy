//! The settings of an Installation as a person writes them, in the file of a
//! Project and in the editor (docs/contracts/project.md).
//!
//! ```toml
//! [ports.app]
//! http = 3456              # or "0.0.0.0:3456", or false
//! [networks]
//! edge = "edge"            # a network of the server, or false
//! [aliases.app]
//! edge = ["vikunja"]       # instead of the names of project.toml
//! ```
use super::{Connection, HostBinding, Setting, SettingsChange};
use crate::value::{LogicalName, NetworkName};
use std::collections::BTreeSet;

/// The values a text gives. An error names the line's key.
pub fn parse(text: &str) -> Result<SettingsChange, String> {
    let document: toml::Table = toml::from_str(text).map_err(|error: toml::de::Error| {
        let line = error
            .span()
            .map(|span| text.get(..span.start).unwrap_or(text).matches('\n').count() + 1);
        line.map_or_else(String::new, |line| format!("line {line}: ")) + error.message()
    })?;
    let mut change = SettingsChange::default();
    for (section, value) in &document {
        let entries = table(section, value)?;
        match section.as_str() {
            "ports" => each(section, entries, |service, port, value, field| {
                Ok(Setting::Port {
                    service,
                    port,
                    host: host(value, field)?,
                })
            }),
            "aliases" => each(section, entries, |service, network, value, field| {
                Ok(Setting::Aliases {
                    service,
                    network,
                    names: names(value, field)?,
                })
            }),
            "networks" => entries
                .iter()
                .map(|(network, value)| {
                    let field = format!("networks.{network}");
                    Ok(Setting::Network {
                        network: name(network, &field)?,
                        connection: connection(value, &field)?,
                    })
                })
                .collect(),
            _ => Err(format!(
                "{section}: expected [ports.SERVICE], [networks] or [aliases.SERVICE]"
            )),
        }
        .map(|settings: Vec<Setting>| change.extend(settings))?;
    }
    Ok(change)
}

fn table<'a>(field: &str, value: &'a toml::Value) -> Result<&'a toml::Table, String> {
    value
        .as_table()
        .ok_or_else(|| format!("{field}: expected a table"))
}

/// The settings of `[SECTION.SERVICE]` tables.
fn each(
    section: &str,
    services: &toml::Table,
    read: impl Fn(LogicalName, LogicalName, &toml::Value, &str) -> Result<Setting, String>,
) -> Result<Vec<Setting>, String> {
    let mut settings = Vec::new();
    for (service, entries) in services {
        let field = format!("{section}.{service}");
        let service = name(service, &field)?;
        for (key, value) in table(&field, entries)? {
            let field = format!("{field}.{key}");
            settings.push(read(service.clone(), name(key, &field)?, value, &field)?);
        }
    }
    Ok(settings)
}

fn name(text: &str, field: &str) -> Result<LogicalName, String> {
    LogicalName::new(text).map_err(|error| format!("{field}: {error}"))
}

fn host(value: &toml::Value, field: &str) -> Result<Option<HostBinding>, String> {
    if is_false(value) {
        return Ok(None);
    }
    let port = value.as_integer().map(|port| port.to_string());
    let text = port
        .or_else(|| value.as_str().map(str::to_owned))
        .ok_or_else(|| format!("{field}: expected 3456, \"0.0.0.0:3456\" or false"))?;
    text.parse()
        .map(Some)
        .map_err(|error| format!("{field}: {error}"))
}

fn connection(value: &toml::Value, field: &str) -> Result<Connection, String> {
    if is_false(value) {
        return Ok(Connection::Out);
    }
    let network = value.as_str().ok_or_else(|| {
        format!("{field}: expected the name of a network of the server, or false")
    })?;
    NetworkName::new(network)
        .map(Connection::Network)
        .map_err(|error| format!("{field}: {error}"))
}

fn names(value: &toml::Value, field: &str) -> Result<Option<BTreeSet<LogicalName>>, String> {
    let expected = || format!("{field}: expected names, as [\"shop\"], or false");
    if is_false(value) {
        return Ok(None);
    }
    let names = value.as_array().ok_or_else(expected)?.iter();
    names
        .map(|value| name(value.as_str().ok_or_else(expected)?, field))
        .collect::<Result<_, _>>()
        .map(Some)
}

fn is_false(value: &toml::Value) -> bool {
    value.as_bool() == Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_text_cannot_say_is_refused_with_its_place() {
        for (text, says) in [
            ("[ports.app]\nhttp = 0\n", "ports.app.http: "),
            ("[ports.app]\nhttp = true\n", "expected 3456"),
            ("[ports.App]\nhttp = 1\n", "ports.App: "),
            ("[ports]\nhttp = 1\n", "ports.http: expected a table"),
            (
                "[networks]\nedge = [\"shop\"]\n",
                "a network of the server, or false",
            ),
            ("[networks.app]\nedge = [\"shop\"]\n", "networks.app: "),
            ("[aliases.app]\nedge = \"shop\"\n", "expected names"),
            ("[aliases.app]\nedge = [\"Shop\"]\n", "aliases.app.edge: "),
            ("[port.app]\nhttp = 1\n", "expected [ports.SERVICE]"),
            ("[ports.app]\nhttp = 1\nhttp = 2\n", "line 3: "),
        ] {
            let refused = parse(text).unwrap_err();
            assert!(refused.contains(says), "{text}: {refused}");
        }
    }
}
