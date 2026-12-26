//! One value of the settings, and a change of some of them. Every way to
//! change settings makes the same [`SettingsChange`]: an option of a command,
//! the edited text and a file. What a change does not name stays.
use super::HostBinding;
use crate::{
    manifest::{ProjectDefinition, Service},
    rule::RuleError,
    value::{LogicalName, NetworkName},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

/// The network of the Store behind a network the Project declares.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Connection {
    /// The services that ask for it stay out of it, on purpose.
    Out,
    Network(NetworkName),
}
impl fmt::Display for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Out => f.write_str("false"),
            Self::Network(name) => name.fmt(f),
        }
    }
}

/// Which value of the settings: `app.http` for a port, the Project's name
/// for a network, `app.edge` for the names of a service on one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SettingKey {
    Port {
        service: LogicalName,
        port: LogicalName,
    },
    Network(LogicalName),
    Aliases {
        service: LogicalName,
        network: LogicalName,
    },
}
impl fmt::Display for SettingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Port { service, port } => write!(f, "port {service}.{port}"),
            Self::Network(network) => write!(f, "network {network}"),
            Self::Aliases { service, network } => write!(f, "names of {service} on {network}"),
        }
    }
}

/// One value with its key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Setting {
    Port {
        service: LogicalName,
        port: LogicalName,
        /// `None` publishes nothing.
        host: Option<HostBinding>,
    },
    Network {
        network: LogicalName,
        connection: Connection,
    },
    Aliases {
        service: LogicalName,
        network: LogicalName,
        /// `None` is the names project.toml gives.
        names: Option<BTreeSet<LogicalName>>,
    },
}
impl Setting {
    pub fn key(&self) -> SettingKey {
        match self {
            Self::Port { service, port, .. } => SettingKey::Port {
                service: service.clone(),
                port: port.clone(),
            },
            Self::Network { network, .. } => SettingKey::Network(network.clone()),
            Self::Aliases {
                service, network, ..
            } => SettingKey::Aliases {
                service: service.clone(),
                network: network.clone(),
            },
        }
    }
    /// Whether it is the value nobody has to decide: a closed port, the
    /// Project's names. A network always needs an answer.
    pub fn is_default(&self) -> bool {
        match self {
            Self::Port { host, .. } => host.is_none(),
            Self::Network { .. } => false,
            Self::Aliases { names, .. } => names.is_none(),
        }
    }
    /// Whether it asks for nothing, so that a Release without the name has
    /// nothing to refuse.
    pub fn is_off(&self) -> bool {
        match self {
            Self::Network { connection, .. } => *connection == Connection::Out,
            Self::Port { .. } | Self::Aliases { .. } => self.is_default(),
        }
    }
    /// The value alone, for people.
    pub fn value(&self) -> String {
        match self {
            Self::Port { host, .. } => host.map_or_else(|| "closed".to_owned(), |h| h.to_string()),
            Self::Network { connection, .. } => match connection {
                Connection::Out => "not joined".to_owned(),
                Connection::Network(name) => name.to_string(),
            },
            Self::Aliases { names, .. } => names.as_ref().map_or_else(
                || "the names of project.toml".to_owned(),
                |names| {
                    let names: Vec<&str> = names.iter().map(LogicalName::as_str).collect();
                    names.join(", ")
                },
            ),
        }
    }
}

/// Whether both are the same value; one that is missing is the default.
pub(super) fn same(one: Option<&Setting>, other: Option<&Setting>) -> bool {
    let decided = |setting: &&Setting| !setting.is_default();
    one.filter(decided) == other.filter(decided)
}

/// Some values of the settings, each at most once.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<Setting>", into = "Vec<Setting>")]
pub struct SettingsChange(BTreeMap<SettingKey, Setting>);
impl SettingsChange {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = &Setting> {
        self.0.values()
    }
    pub fn get(&self, key: &SettingKey) -> Option<&Setting> {
        self.0.get(key)
    }
    /// Add a value the change does not name yet.
    pub fn add(&mut self, setting: Setting) -> Result<(), RuleError> {
        let key = setting.key();
        if self.0.contains_key(&key) {
            return Err(RuleError::SettingTwice(key));
        }
        self.0.insert(key, setting);
        Ok(())
    }
    /// Change decided values: one that goes back to its default is not
    /// decided any more.
    pub(super) fn apply(&mut self, change: &Self) {
        self.extend(change.iter().cloned());
        self.0.retain(|_, setting| !setting.is_default());
    }
    pub(super) fn retain(&mut self, keep: impl Fn(&Setting) -> bool) {
        self.0.retain(|_, setting| keep(setting));
    }
}
impl Extend<Setting> for SettingsChange {
    /// The last value of a key counts.
    fn extend<I: IntoIterator<Item = Setting>>(&mut self, settings: I) {
        let settings = settings.into_iter();
        self.0
            .extend(settings.map(|setting| (setting.key(), setting)));
    }
}
impl FromIterator<Setting> for SettingsChange {
    fn from_iter<I: IntoIterator<Item = Setting>>(settings: I) -> Self {
        let mut change = Self::default();
        change.extend(settings);
        change
    }
}
impl TryFrom<Vec<Setting>> for SettingsChange {
    type Error = RuleError;
    fn try_from(settings: Vec<Setting>) -> Result<Self, RuleError> {
        let mut change = Self::default();
        settings
            .into_iter()
            .try_for_each(|setting| change.add(setting))?;
        Ok(change)
    }
}
impl From<SettingsChange> for Vec<Setting> {
    fn from(change: SettingsChange) -> Self {
        change.0.into_values().collect()
    }
}

/// What a Release asks an Installation for: the ports its services listen on
/// and the networks they need, with the names they carry there.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclaredSettings {
    /// Service → port name → port in the container.
    pub ports: BTreeMap<LogicalName, BTreeMap<LogicalName, u16>>,
    /// Service → network → the service's names there.
    pub networks: BTreeMap<LogicalName, BTreeMap<LogicalName, BTreeSet<LogicalName>>>,
}
impl DeclaredSettings {
    pub fn of(definition: &ProjectDefinition) -> Self {
        Self::of_services(definition.sections().services())
    }
    pub fn of_services(services: &BTreeMap<LogicalName, Service>) -> Self {
        let ports = services.iter().filter(|(_, s)| !s.ports().is_empty());
        let networks = services.iter().filter(|(_, s)| !s.networks().is_empty());
        Self {
            ports: ports
                .map(|(name, service)| (name.clone(), service.ports().clone()))
                .collect(),
            networks: networks
                .map(|(name, service)| (name.clone(), service.networks().clone()))
                .collect(),
        }
    }
    /// The networks any service needs.
    pub fn network_names(&self) -> BTreeSet<&LogicalName> {
        self.networks.values().flat_map(BTreeMap::keys).collect()
    }
    pub fn declares(&self, key: &SettingKey) -> bool {
        match key {
            SettingKey::Port { service, port } => self
                .ports
                .get(service)
                .is_some_and(|ports| ports.contains_key(port)),
            SettingKey::Network(network) => self.network_names().contains(network),
            SettingKey::Aliases { service, network } => self
                .networks
                .get(service)
                .is_some_and(|networks| networks.contains_key(network)),
        }
    }
    /// A value for a name the Release does not have is a mistake, except that
    /// it is off: there is nothing to turn off.
    pub fn expects(&self, setting: &Setting) -> Result<(), RuleError> {
        let key = setting.key();
        if setting.is_off() || self.declares(&key) {
            return Ok(());
        }
        Err(self.lacks(key))
    }
    pub(super) fn lacks(&self, key: SettingKey) -> RuleError {
        RuleError::SettingNotDeclared {
            declared: self.names_like(&key),
            key,
        }
    }
    /// The names a value of the kind of `key` can have, as the options write
    /// them.
    pub(super) fn names_like(&self, key: &SettingKey) -> Vec<String> {
        fn pairs<T>(of: &BTreeMap<LogicalName, BTreeMap<LogicalName, T>>) -> Vec<String> {
            of.iter()
                .flat_map(|(service, names)| {
                    names.keys().map(move |name| format!("{service}.{name}"))
                })
                .collect()
        }
        match key {
            SettingKey::Port { .. } => pairs(&self.ports),
            SettingKey::Network(_) => {
                let names = self.network_names().into_iter();
                names.map(ToString::to_string).collect()
            }
            SettingKey::Aliases { .. } => pairs(&self.networks),
        }
    }
}

/// One value two settings differ in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingDifference {
    pub key: SettingKey,
    /// The value before; `None` where there was none to decide.
    pub before: Option<Setting>,
    pub after: Option<Setting>,
}
