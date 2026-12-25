//! The Installation's settings in the working copy:
//! `.vsd/config/REMOTE/STORE/NAME.settings.toml` (docs/contracts/project.md).
//! `[ports.SERVICE]` maps a declared port to its host side, `"127.0.0.1:8080"`
//! or a bare port (`8080`, on 127.0.0.1). `[networks.SERVICE]` maps a network
//! of the Store to the names its other members call the service by. The server
//! checks the names.
use crate::private_files::bounded_read;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    path::Path,
};
use vsdeploy_domain::{
    Digest, LogicalName, NetworkName,
    settings::{HostBinding, InstallationSettings, Networks, Ports},
};

/// Largest settings file read.
pub(super) const MAX_BYTES: u64 = 64 * 1024;

/// What a file that has none yet starts with.
pub(crate) const TEMPLATE: &str = "\
# Settings of this Installation, sent with every `vsd config push`.
# Publish a port the Release declares on the host: [ports.SERVICE] with
# PORT = HOST for a service of deploy/project.toml and one of its `ports`.
# For `[services.app]` with `ports = { http = 8080 }`:
#
# [ports.app]
# http = \"127.0.0.1:8080\"   # or 8080, or \"0.0.0.0:8080\" for every address
#
# Join a network made with `vsd network create`, so that services of other
# Installations reach this one by name: [networks.SERVICE] with
# NETWORK = [NAME, ...], the names it has there. [] is a member without a name.
#
# [networks.app]
# edge = [\"shop\"]          # others on network edge open http://shop:8080
";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(default)]
    ports: BTreeMap<String, BTreeMap<String, Binding>>,
    #[serde(default)]
    networks: BTreeMap<String, BTreeMap<String, Vec<String>>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Binding {
    Port(u16),
    Text(String),
}

/// The settings in `path` and the digest of the very bytes parsed; a
/// missing file means no settings and no digest. An error says why the file
/// cannot be used.
pub(super) fn read_digested(path: &Path) -> Result<(InstallationSettings, Option<Digest>), String> {
    let data = match bounded_read(path, MAX_BYTES) {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((InstallationSettings::default(), None));
        }
        Err(error) => return Err(error.to_string()),
    };
    let digest = Digest::of(&data);
    let text = String::from_utf8(data).map_err(|_| "not UTF-8".to_owned())?;
    let settings = parse(&text)?;
    Ok((settings, Some(digest)))
}

fn parse(text: &str) -> std::result::Result<InstallationSettings, String> {
    let document: Document = toml::from_str(text).map_err(|e| e.message().to_owned())?;
    Ok(InstallationSettings::new(
        ports(document.ports)?,
        networks(document.networks)?,
    ))
}

fn ports(
    document: BTreeMap<String, BTreeMap<String, Binding>>,
) -> std::result::Result<Ports, String> {
    let mut ports = Ports::new();
    for (service, entries) in document {
        let service = LogicalName::new(&service).map_err(|e| format!("ports.{service}: {e}"))?;
        let mut bindings = BTreeMap::new();
        for (port, binding) in entries {
            let field = format!("ports.{service}.{port}");
            let name = LogicalName::new(&port).map_err(|e| format!("{field}: {e}"))?;
            let binding = match binding {
                Binding::Port(port) => HostBinding::new(HostBinding::DEFAULT_ADDRESS, port),
                Binding::Text(text) => text.parse(),
            }
            .map_err(|e| format!("{field}: {e}"))?;
            bindings.insert(name, binding);
        }
        ports.insert(service, bindings);
    }
    Ok(ports)
}

fn networks(
    document: BTreeMap<String, BTreeMap<String, Vec<String>>>,
) -> std::result::Result<Networks, String> {
    let mut networks = Networks::new();
    for (service, entries) in document {
        let service = LogicalName::new(&service).map_err(|e| format!("networks.{service}: {e}"))?;
        let mut joined = BTreeMap::new();
        for (network, aliases) in entries {
            let field = format!("networks.{service}.{network}");
            let name = NetworkName::new(&network).map_err(|e| format!("{field}: {e}"))?;
            let aliases = aliases
                .into_iter()
                .map(LogicalName::new)
                .collect::<Result<BTreeSet<_>, _>>()
                .map_err(|e| format!("{field}: {e}"))?;
            joined.insert(name, aliases);
        }
        networks.insert(service, joined);
    }
    Ok(networks)
}

/// The file text of `settings`, after the template's comments.
pub(super) fn render(settings: &InstallationSettings) -> String {
    let mut text = TEMPLATE.to_owned();
    for (service, ports) in settings.ports() {
        let _ = write!(text, "\n[ports.{service}]\n");
        for (port, binding) in ports {
            let _ = writeln!(text, "{port} = \"{binding}\"");
        }
    }
    for (service, joined) in settings.networks() {
        let _ = write!(text, "\n[networks.{service}]\n");
        for (network, aliases) in joined {
            let names: Vec<String> = aliases.iter().map(|name| format!("\"{name}\"")).collect();
            let _ = writeln!(text, "{network} = [{}]", names.join(", "));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_name_networks_with_and_without_names_there() {
        let text = "[networks.web]\nedge = [\"shop\", \"cart\"]\nmon = []\n";
        let settings = parse(text).unwrap();
        assert_eq!(
            render(&settings).strip_prefix(TEMPLATE).unwrap(),
            "\n[networks.web]\nedge = [\"cart\", \"shop\"]\nmon = []\n"
        );
        assert_eq!(parse(&render(&settings)).unwrap(), settings);
    }

    /// Every example of the template is valid once it is no comment.
    #[test]
    fn the_examples_of_the_template_are_valid() {
        let examples: String = TEMPLATE
            .lines()
            .filter_map(|line| line.strip_prefix("# "))
            .filter(|line| line.starts_with('[') && line.ends_with(']') || line.contains(" = "))
            .filter(|line| !line.starts_with("For") && !line.starts_with("PORT"))
            .filter(|line| !line.contains("NETWORK ="))
            .fold(String::new(), |text, line| text + line + "\n");
        let settings = parse(&examples).unwrap();
        assert_eq!((settings.ports().len(), settings.networks().len()), (1, 1));
    }

    #[test]
    fn settings_read_bare_ports_and_addresses_and_round_trip() {
        let settings = parse("[ports.web]\nhttp = 8080\nadmin = \"0.0.0.0:9090\"\n").unwrap();
        let web = LogicalName::new("web").unwrap();
        let http = LogicalName::new("http").unwrap();
        assert_eq!(
            settings.binding(&web, &http).unwrap().to_string(),
            "127.0.0.1:8080"
        );
        assert_eq!(parse(&render(&settings)).unwrap(), settings);
        assert_eq!(parse(TEMPLATE).unwrap(), InstallationSettings::default());
        for bad in [
            "[ports.Web]\nhttp = 1\n",
            "[ports.web]\nhttp = \"localhost:1\"\n",
            "port = 1\n",
            "[networks.web]\nedge = \"shop\"\n",
            "[networks.web]\nedge = [\"Shop\"]\n",
            "[networks.web]\nEdge = []\n",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
