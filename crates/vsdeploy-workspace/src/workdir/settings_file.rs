//! The Installation's settings in the working copy:
//! `.vsd/config/REMOTE/STORE/NAME.settings.toml` (docs/contracts/project.md).
//! `[ports.SERVICE]` maps a declared port to its host side, `"127.0.0.1:8080"`
//! or a bare port (`8080`, on 127.0.0.1). The server checks the names.
use crate::private_files::bounded_read;
use serde::Deserialize;
use std::{collections::BTreeMap, fmt::Write as _, path::Path};
use vsdeploy_domain::{
    Digest, LogicalName,
    settings::{HostBinding, InstallationSettings},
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
";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(default)]
    ports: BTreeMap<String, BTreeMap<String, Binding>>,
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
    let mut ports = BTreeMap::new();
    for (service, entries) in document.ports {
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
    Ok(InstallationSettings::new(ports))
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
    text
}

#[cfg(test)]
mod tests {
    use super::*;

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
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
