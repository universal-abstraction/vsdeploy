//! What the bootstrap commands of `vsd-server` print (`store init`, `store
//! show`, `store list`, `doctor`, `prepare`): one JSON document on standard output, which the
//! client decodes into these types. They are not session messages, so the
//! protocol number does not cover them; client and server share one build,
//! which `--version` names ([`ServerBuild`]).
use serde::{Deserialize, Serialize};
use std::fmt;
use vsdeploy_domain::{StoreId, StoreName, manifest::BackendKind};

/// One Store as `store init` and `store show` describe it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreFacts {
    pub name: StoreName,
    pub id: StoreId,
    pub backend: BackendKind,
    /// The Store schema (`PRAGMA user_version`).
    pub schema: u32,
}

/// The Stores of the runtime account, as `store list` prints them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreNames {
    pub stores: Vec<StoreName>,
}

/// What `vsd-server doctor --store NAME` prints: the facts of the
/// host vsd needs, as the backend and the core read them, without changing
/// anything.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostReport {
    pub server_version: vsdeploy_domain::Version,
    pub findings: Vec<vsdeploy_domain::host::Finding>,
}

/// What `vsd-server prepare --account NAME` prints: what the backend needs an
/// administrator to set up on the host for that account, once.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostPreparation {
    /// What is already in order, one line each.
    pub in_place: Vec<String>,
    /// Shell commands still to run, in order.
    pub commands: Vec<String>,
}

/// What `vsd-server --version` prints, one line: `VERSION protocol N`. Two
/// builds of one version can speak different protocols between releases, so
/// the client compares both before it uploads, installs or blames the server.
/// A server of protocol 30 or older prints only `VERSION`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerBuild {
    pub version: String,
    /// `None` for a server that does not print it: protocol 30 or older.
    pub protocol: Option<u32>,
}

impl ServerBuild {
    /// This build of `version`, speaking [`crate::PROTOCOL`].
    pub fn current(version: &str) -> Self {
        Self {
            version: version.to_owned(),
            protocol: Some(crate::PROTOCOL),
        }
    }

    /// Read the line `--version` printed; `None` if it is neither form.
    pub fn parse(line: &str) -> Option<Self> {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            [version] => Some(Self {
                version: (*version).to_owned(),
                protocol: None,
            }),
            [version, "protocol", number] => Some(Self {
                version: (*version).to_owned(),
                protocol: Some(number.parse().ok()?),
            }),
            _ => None,
        }
    }

    /// The line `vsd-server --version` prints.
    pub fn line(&self) -> String {
        match self.protocol {
            Some(protocol) => format!("{} protocol {protocol}", self.version),
            None => self.version.clone(),
        }
    }
}

/// `0.8.0 (protocol 31)`, or `0.8.0 (protocol 30 or older)` for a server that
/// does not say.
impl fmt::Display for ServerBuild {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.protocol {
            Some(protocol) => write!(formatter, "{} (protocol {protocol})", self.version),
            None => write!(formatter, "{} (protocol 30 or older)", self.version),
        }
    }
}

#[cfg(test)]
mod build_tests {
    use super::ServerBuild;

    #[test]
    fn a_build_line_names_the_protocol_and_older_ones_are_read_too() {
        let current = ServerBuild::current("0.8.0");
        assert_eq!(
            current.line(),
            format!("0.8.0 protocol {}", crate::PROTOCOL)
        );
        assert_eq!(ServerBuild::parse(&current.line()), Some(current.clone()));
        let old = ServerBuild::parse("0.8.0\n").unwrap();
        assert_eq!(old.protocol, None);
        assert_ne!(old, current, "same version, other protocol");
        assert_eq!(old.to_string(), "0.8.0 (protocol 30 or older)");
        assert_eq!(
            current.to_string(),
            format!("0.8.0 (protocol {})", crate::PROTOCOL)
        );
        for line in [
            "",
            "0.8.0 protocol",
            "0.8.0 protocol x",
            "0.8.0 api 31",
            "a b c d",
        ] {
            assert_eq!(ServerBuild::parse(line), None, "{line:?}");
        }
    }
}
