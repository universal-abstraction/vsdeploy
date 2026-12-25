//! The installation config as text: what `installation edit` opens and what
//! a settings file holds (docs/contracts/project.md).
//!
//! ```toml
//! [ports.app]
//! http = 3456              # or "0.0.0.0:3456", or false
//! [networks]
//! edge = "edge"            # a network of the server, or false
//! [aliases.app]
//! edge = ["vikunja"]       # instead of the names of project.toml
//! ```
use crate::target::InstallationOn;
use std::{collections::BTreeSet, fmt::Write as _};
use vsdeploy_domain::{
    InstallationName, LogicalName, NetworkName,
    settings::{Connection, DeclaredSettings, HostBinding, Setting, SettingKey, SettingsChange},
};
use vsdeploy_protocol::SettingsView;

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
    let text = match value {
        toml::Value::Boolean(false) => return Ok(None),
        toml::Value::Integer(port) => port.to_string(),
        toml::Value::String(text) => text.clone(),
        _ => return Err(format!("{field}: expected 3456, \"0.0.0.0:3456\" or false")),
    };
    text.parse()
        .map(Some)
        .map_err(|error| format!("{field}: {error}"))
}

fn connection(value: &toml::Value, field: &str) -> Result<Connection, String> {
    match value {
        toml::Value::Boolean(false) => Ok(Connection::Out),
        toml::Value::String(network) => NetworkName::new(network)
            .map(Connection::Network)
            .map_err(|error| format!("{field}: {error}")),
        _ => Err(format!(
            "{field}: expected the name of a network of the server, or false"
        )),
    }
}

fn names(value: &toml::Value, field: &str) -> Result<Option<BTreeSet<LogicalName>>, String> {
    let expected = || format!("{field}: expected names, as [\"shop\"], or false");
    match value {
        toml::Value::Boolean(false) => Ok(None),
        toml::Value::Array(names) => names
            .iter()
            .map(|value| name(value.as_str().ok_or_else(expected)?, field))
            .collect::<Result<_, _>>()
            .map(Some),
        _ => Err(expected()),
    }
}

/// Every value there is to settle, as the server has it: a port that is not
/// published is closed, and a network nobody answered is left out.
pub fn complete(view: &SettingsView) -> SettingsChange {
    let declared = &view.declared;
    let decided = |key: SettingKey| view.values.get(&key).cloned();
    let mut all = view.values.clone();
    for (service, ports) in &declared.ports {
        all.extend(ports.keys().map(|port| {
            let closed = Setting::Port {
                service: service.clone(),
                port: port.clone(),
                host: None,
            };
            decided(closed.key()).unwrap_or(closed)
        }));
    }
    for (service, networks) in &declared.networks {
        all.extend(networks.keys().map(|network| {
            let own = Setting::Aliases {
                service: service.clone(),
                network: network.clone(),
                names: None,
            };
            decided(own.key()).unwrap_or(own)
        }));
    }
    all
}

/// What an edited text changes, and the lines that are gone from it: a
/// missing line changes nothing, because `false` is how a port closes.
pub fn edited(before: &SettingsChange, after: &SettingsChange) -> (SettingsChange, Vec<Setting>) {
    let changed = after
        .iter()
        .filter(|setting| before.get(&setting.key()) != Some(*setting));
    let gone = before
        .iter()
        .filter(|setting| !setting.is_default() && after.get(&setting.key()).is_none());
    (changed.cloned().collect(), gone.cloned().collect())
}

/// What `installation edit` opens. `networks` are the ones of the server.
pub fn editable(on: &InstallationOn, view: &SettingsView, networks: &[NetworkName]) -> String {
    let release = view
        .release
        .map_or_else(String::new, |release| format!(", for Release {release}"));
    let head = format!(
        "# Ports and networks of {} on {}{release}.\n\
         # Save and close the editor: vsd shows what changes before anything runs.\n\
         # Without a change nothing happens.\n",
        on.name, on.target
    );
    head + &body(view, Some(networks))
}

/// A new settings file of an Installation.
pub fn file(name: &InstallationName, view: &SettingsView) -> String {
    let head = format!(
        "# Ports and networks of {name}.\n\
         # `vsd installation create {name}` starts with these values. After that the server\n\
         # keeps them: `vsd installation edit` changes them there, `vsd installation export`\n\
         # brings this file up to date, `vsd deploy --settings FILE` sends it.\n"
    );
    head + &body(view, None)
}

/// The copy in `.vsd/`.
pub(super) fn kept(on: &InstallationOn, view: &SettingsView) -> String {
    let head = format!(
        "# Ports and networks of {} on {}, as the server has them.\n\
         # vsd writes this copy after each change and never reads it. If the server is\n\
         # lost: vsd installation create {} --settings THIS_FILE\n",
        on.name, on.target, on.name
    );
    head + &body(view, None)
}

/// `networks`: the choice for a person, said beside the answers.
fn body(view: &SettingsView, networks: Option<&[NetworkName]>) -> String {
    let declared = &view.declared;
    let all = complete(view);
    let mut text = String::new();
    if declared.ports.is_empty() && declared.networks.is_empty() {
        text.push_str(
            "\n# The Release declares no ports and no networks: there is nothing to set.\n",
        );
    }
    if !declared.ports.is_empty() {
        text.push_str(
            "\n# Ports on the server: 3456 is reachable from the server itself, \"0.0.0.0:3456\"\n\
             # from everywhere, false publishes nothing.\n",
        );
    }
    for (service, ports) in &declared.ports {
        let _ = write!(text, "\n[ports.{service}]\n");
        let settings = ports.iter().filter_map(|(port, inside)| {
            let key = SettingKey::Port {
                service: service.clone(),
                port: port.clone(),
            };
            Some((all.get(&key)?, inside))
        });
        for (setting, inside) in settings {
            let _ = writeln!(text, "{}  # port {inside} of the container", line(setting));
        }
    }
    body_networks(&mut text, declared, &all, networks);
    text
}

fn body_networks(
    text: &mut String,
    declared: &DeclaredSettings,
    all: &SettingsChange,
    networks: Option<&[NetworkName]>,
) {
    if declared.networks.is_empty() {
        return;
    }
    text.push_str(
        "\n# Networks the project needs, each with the network of the server it is; false\n\
         # stays out of it.\n",
    );
    if let Some(networks) = networks {
        let names: Vec<&str> = networks.iter().map(NetworkName::as_str).collect();
        let _ = if names.is_empty() {
            writeln!(text, "# The server has none yet: vsd network create NAME.")
        } else {
            writeln!(text, "# The server has: {}.", names.join(", "))
        };
    }
    text.push_str("[networks]\n");
    for network in declared.network_names() {
        let who = members(declared, network);
        let _ = match all.get(&SettingKey::Network(network.clone())) {
            Some(setting) => writeln!(text, "{}  # {who}", line(setting)),
            None => writeln!(text, "# {network} = false  # not answered yet; {who}"),
        };
    }
    text.push_str("\n# Other names for a service on a network than the ones of project.toml.\n");
    for (service, joined) in &declared.networks {
        let own = |network: &LogicalName| {
            all.get(&SettingKey::Aliases {
                service: service.clone(),
                network: network.clone(),
            })
        };
        let decided = joined
            .keys()
            .any(|network| own(network).is_some_and(|setting| !setting.is_default()));
        let quiet = if decided { "" } else { "# " };
        let _ = writeln!(text, "{quiet}[aliases.{service}]");
        for (network, names) in joined {
            let _ = match own(network).filter(|setting| !setting.is_default()) {
                Some(setting) => writeln!(text, "{}", line(setting)),
                None => writeln!(text, "# {network} = {}", list(names)),
            };
        }
    }
}

/// "app as vikunja, worker": who joins a network the Project declares.
fn members(declared: &DeclaredSettings, network: &LogicalName) -> String {
    let services = declared.networks.iter();
    let members = services.filter_map(|(service, joined)| {
        let names = joined.get(network)?;
        let names: Vec<&str> = names.iter().map(LogicalName::as_str).collect();
        Some(if names.is_empty() {
            service.to_string()
        } else {
            format!("{service} as {}", names.join(", "))
        })
    });
    members.collect::<Vec<_>>().join("; ")
}

fn list(names: &BTreeSet<LogicalName>) -> String {
    let names: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
    format!("[{}]", names.join(", "))
}

/// The table a value is in, and its name there.
fn place(key: &SettingKey) -> (String, &LogicalName) {
    match key {
        SettingKey::Port { service, port } => (format!("ports.{service}"), port),
        SettingKey::Network(network) => ("networks".to_owned(), network),
        SettingKey::Aliases { service, network } => (format!("aliases.{service}"), network),
    }
}

fn value(setting: &Setting) -> String {
    match setting {
        Setting::Port {
            host: Some(host), ..
        } if host.address() == HostBinding::DEFAULT_ADDRESS => host.port().to_string(),
        Setting::Port {
            host: Some(host), ..
        } => format!("\"{host}\""),
        Setting::Network {
            connection: Connection::Network(network),
            ..
        } => format!("\"{network}\""),
        Setting::Aliases {
            names: Some(names), ..
        } => list(names),
        Setting::Port { host: None, .. }
        | Setting::Network {
            connection: Connection::Out,
            ..
        }
        | Setting::Aliases { names: None, .. } => "false".to_owned(),
    }
}

fn line(setting: &Setting) -> String {
    let key = setting.key();
    format!("{} = {}", place(&key).1, value(setting))
}

/// `text` with the server's values: only values that differ change, in
/// place, and new ones are added at the end of their table.
pub(super) fn refresh(text: &str, view: &SettingsView) -> Result<String, String> {
    let file = parse(text)?;
    let server = complete(view);
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    for setting in server.iter() {
        let key = setting.key();
        if file.get(&key) == Some(setting) {
            continue;
        }
        let (section, name) = place(&key);
        match (file.get(&key), last_line_of(&lines, &section)) {
            (Some(_), _) => {
                let line = find(&mut lines, &section, name.as_str());
                let line = line.ok_or_else(|| by_hand(&key, setting))?;
                *line = replaced(line, &value(setting));
            }
            (None, _) if matches!(setting, Setting::Aliases { names: None, .. }) => {}
            (None, Some(last)) => lines.insert(last + 1, line(setting)),
            (None, None) => {
                lines.extend([String::new(), format!("[{section}]"), line(setting)]);
            }
        }
    }
    let refreshed = lines.join("\n") + "\n";
    // The lines were changed as text: only what reads back as the server's
    // values is written.
    let read = parse(&refreshed).unwrap_or_default();
    let missed = server.iter().find(|setting| {
        let found = read.get(&setting.key());
        found != Some(*setting) && !(found.is_none() && setting.is_default())
    });
    match missed {
        None => Ok(refreshed),
        Some(setting) => Err(by_hand(&setting.key(), setting)),
    }
}

fn by_hand(key: &SettingKey, setting: &Setting) -> String {
    let (section, _) = place(key);
    format!(
        "vsd cannot change this file by itself; write `{}` under [{section}], or move the file \
         away and export again",
        line(setting)
    )
}

/// The table a line opens: `[ports.app]  # comment` is `ports.app`.
fn header(line: &str) -> Option<String> {
    let inside = line.trim().strip_prefix('[')?.split(']').next()?;
    Some(inside.replace([' ', '"', '\''], ""))
}

/// The last line of a table that is not blank or a comment.
fn last_line_of(lines: &[String], section: &str) -> Option<usize> {
    let mut inside = false;
    let mut last = None;
    for (number, line) in lines.iter().enumerate() {
        if let Some(header) = header(line) {
            inside = header == section;
        }
        let bare = line.trim();
        if inside && !bare.is_empty() && !bare.starts_with('#') {
            last = Some(number);
        }
    }
    last
}

fn find<'a>(lines: &'a mut [String], section: &str, name: &str) -> Option<&'a mut String> {
    let mut inside = false;
    lines.iter_mut().find(|line| {
        if let Some(header) = header(line) {
            inside = header == section;
            return false;
        }
        let key = line.split('=').next().unwrap_or_default();
        inside && key.trim().trim_matches(['"', '\'']) == name
    })
}

/// `key = OLD  # comment` with a new value.
fn replaced(line: &str, value: &str) -> String {
    let (key, old) = line.split_once('=').unwrap_or((line, ""));
    let mut quoted = false;
    let comment = old.char_indices().find(|(_, letter)| {
        quoted ^= *letter == '"';
        *letter == '#' && !quoted
    });
    let comment = comment.map_or("", |(at, _)| old.get(at..).unwrap_or_default());
    let gap = if comment.is_empty() { "" } else { "  " };
    format!("{} = {value}{gap}{comment}", key.trim_end())
}

#[cfg(test)]
#[path = "text_tests.rs"]
mod tests;
