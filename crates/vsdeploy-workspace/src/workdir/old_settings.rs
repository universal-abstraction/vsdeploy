//! `NAME.settings.toml`: where vsd 0.8 kept the published ports beside the
//! configuration copy. The server keeps them now, so a file whose ports it
//! has is removed, and one with ports that were never sent says how to send
//! them.
use super::copy::CopyError;
use crate::private_files::bounded_read;
use serde::Deserialize;
use std::{collections::BTreeMap, fs, path::Path};
use vsdeploy_domain::{Digest, InstallationName};

const MAX_BYTES: u64 = 64 * 1024;

#[derive(Deserialize)]
struct Document {
    #[serde(default)]
    ports: BTreeMap<String, toml::Table>,
    #[serde(default)]
    networks: BTreeMap<String, toml::Table>,
}

/// Remove the file at `path` unless it has something the Revision with the
/// file `sent` does not.
pub(super) fn retire(
    path: &Path,
    name: &InstallationName,
    sent: Option<Digest>,
) -> Result<(), CopyError> {
    let io = |operation, source| CopyError::Io {
        operation,
        path: path.to_path_buf(),
        source,
    };
    let bytes = match bounded_read(path, MAX_BYTES) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(source) => return Err(io("read", source)),
    };
    let options = if sent == Some(Digest::of(&bytes)) {
        Vec::new()
    } else {
        options(&String::from_utf8_lossy(&bytes)).map_err(|reason| CopyError::Invalid {
            path: path.to_path_buf(),
            reason,
        })?
    };
    if !options.is_empty() {
        return Err(CopyError::OldSettings {
            path: path.to_path_buf(),
            name: name.clone(),
            options: options.join(" "),
        });
    }
    fs::remove_file(path).map_err(|source| io("remove", source))
}

/// The file's values as the options of `installation set`.
fn options(text: &str) -> Result<Vec<String>, String> {
    let document: Document = toml::from_str(text).map_err(|error| error.message().to_owned())?;
    let ports = document.ports.iter().flat_map(|(service, ports)| {
        ports.iter().map(move |(port, host)| {
            let host = host
                .as_str()
                .map_or_else(|| host.to_string(), str::to_owned);
            format!("--port {service}.{port}={host}")
        })
    });
    let networks = document.networks.values().flat_map(toml::Table::keys);
    let networks = networks.map(|network| format!("--network NAME={network}"));
    Ok(ports.chain(networks).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_the_server_has_goes_and_one_it_does_not_have_says_how_to_send_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("web.settings.toml");
        let name = "web".parse().unwrap();
        retire(&path, &name, None).unwrap();
        let text = "[ports.app]\nhttp = 3456\nadmin = \"0.0.0.0:9090\"\n";
        fs::write(&path, text).unwrap();
        let refused = retire(&path, &name, None).unwrap_err().to_string();
        assert!(
            refused.contains(
                "installation set web --port app.admin=0.0.0.0:9090 --port app.http=3456"
            ),
            "{refused}"
        );
        assert!(path.exists());
        retire(&path, &name, Some(Digest::of(text.as_bytes()))).unwrap();
        assert!(!path.exists());
        fs::write(&path, "# Only comments.\n").unwrap();
        retire(&path, &name, None).unwrap();
        assert!(!path.exists());
    }
}
