//! The text of an installation config from what the server has: what
//! `installation edit` opens and what a settings file gets. The domain reads it
//! ([`vsdeploy_domain::settings::text`]).
use crate::target::InstallationOn;
use std::{collections::BTreeSet, fmt::Write as _};
use vsdeploy_domain::{
    InstallationName, LogicalName, NetworkName,
    settings::{
        Connection, DeclaredSettings, HostBinding, Setting, SettingKey, SettingsChange, text::parse,
    },
};
use vsdeploy_protocol::SettingsView;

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

/// The settings file of an Installation from the server's values. One there is
/// (`before`) keeps its comments and its order.
pub fn exported(
    before: Option<&str>,
    name: &InstallationName,
    view: &SettingsView,
) -> Result<String, String> {
    before.map_or_else(|| Ok(file(name, view)), |before| refresh(before, view))
}

/// A new settings file of an Installation.
fn file(name: &InstallationName, view: &SettingsView) -> String {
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
fn refresh(text: &str, view: &SettingsView) -> Result<String, String> {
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
