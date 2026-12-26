//! The installation config: the host side of the ports a Release declares,
//! and the networks of the Store behind the ones it declares. It is the
//! Installation's, not the application's, and part of every Revision
//! (docs/domain.md, Revision).
mod change;
mod origin;

pub use change::{
    Connection, DeclaredSettings, Setting, SettingDifference, SettingKey, SettingsChange,
};
pub use origin::{
    Commit, Delivery, FileChange, LastDelivered, NextSettings, SettingsInput, SettingsOrigin,
};

use crate::{
    attachment::Membership,
    manifest::ProjectDefinition,
    rule::RuleError,
    value::{LogicalName, NetworkName, ValueError},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    net::IpAddr,
    str::FromStr,
};

/// Where a port is published on the host: an IP address and a port.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HostBinding {
    address: IpAddr,
    port: u16,
}
impl HostBinding {
    /// The address when a binding names only a port: reachable from this host
    /// only, for example by a reverse proxy.
    pub const DEFAULT_ADDRESS: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
    pub fn new(address: IpAddr, port: u16) -> Result<Self, ValueError> {
        if port == 0 {
            return Err(ValueError::new(
                "host binding",
                "expected a port from 1 to 65535",
            ));
        }
        Ok(Self { address, port })
    }
    pub fn address(&self) -> IpAddr {
        self.address
    }
    pub fn port(&self) -> u16 {
        self.port
    }
    /// Whether both cannot be published on one host: the same port on the same
    /// address, or on every address of a family the other belongs to.
    /// Listening on `[::]` takes the port of the IPv4 addresses too.
    pub fn conflicts_with(&self, other: &Self) -> bool {
        fn covers(every: IpAddr, one: IpAddr) -> bool {
            every.is_unspecified() && (every.is_ipv6() || one.is_ipv4())
        }
        let (own, others) = (self.address.to_canonical(), other.address.to_canonical());
        self.port == other.port && (own == others || covers(own, others) || covers(others, own))
    }
    /// Whether only programs on the host itself reach it.
    pub fn is_local(&self) -> bool {
        self.address.to_canonical().is_loopback()
    }
}
impl FromStr for HostBinding {
    type Err = ValueError;
    /// `PORT`, `IPV4:PORT` or `[IPV6]:PORT`.
    fn from_str(text: &str) -> Result<Self, ValueError> {
        let error = ValueError::new("host binding", "expected PORT, IPV4:PORT or [IPV6]:PORT");
        if let Ok(port) = text.parse::<u16>() {
            return Self::new(Self::DEFAULT_ADDRESS, port);
        }
        let (address, port) = if let Some(rest) = text.strip_prefix('[') {
            let (address, port) = rest.split_once("]:").ok_or(error.clone())?;
            (
                address.parse::<std::net::Ipv6Addr>().map(IpAddr::V6).ok(),
                port,
            )
        } else {
            let (address, port) = text.rsplit_once(':').ok_or(error.clone())?;
            (
                address.parse::<std::net::Ipv4Addr>().map(IpAddr::V4).ok(),
                port,
            )
        };
        let port = port.parse::<u16>().map_err(|_| error.clone())?;
        Self::new(address.ok_or(error)?, port)
    }
}
impl fmt::Display for HostBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.address {
            IpAddr::V4(address) => write!(f, "{address}:{}", self.port),
            IpAddr::V6(address) => write!(f, "[{address}]:{}", self.port),
        }
    }
}
impl serde::Serialize for HostBinding {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::text_serde::serialize("HostBinding", self, serializer)
    }
}
impl<'de> serde::Deserialize<'de> for HostBinding {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::text_serde::deserialize("HostBinding", deserializer)
    }
}

/// Service → port name → binding.
pub type Ports = BTreeMap<LogicalName, BTreeMap<LogicalName, HostBinding>>;

/// Service → network of the Store → the names other members call it by.
pub type Networks = BTreeMap<LogicalName, BTreeMap<NetworkName, BTreeSet<LogicalName>>>;

/// Service → network of the Project → the names that replace the Project's.
pub type Aliases = BTreeMap<LogicalName, BTreeMap<LogicalName, BTreeSet<LogicalName>>>;

/// The published ports of an Installation and the networks of the Store
/// behind the ones its Release declares. Which service joins one, and under
/// which names, is the Release's; [`InstallationSettings::networks`] puts
/// both together.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationSettings {
    ports: Ports,
    #[serde(default)]
    connections: BTreeMap<LogicalName, Connection>,
    #[serde(default)]
    aliases: Aliases,
    /// What each service joins in a Revision made before Releases declared
    /// their networks; empty in every other one. The stored name is the one
    /// those Revisions have.
    #[serde(default, rename = "networks")]
    attached: Networks,
}
impl InstallationSettings {
    pub fn ports(&self) -> &Ports {
        &self.ports
    }
    /// The network of the Store behind each network of the Project.
    pub fn connections(&self) -> &BTreeMap<LogicalName, Connection> {
        &self.connections
    }
    /// The binding of one declared port, if it is published.
    pub fn binding(&self, service: &LogicalName, port: &LogicalName) -> Option<HostBinding> {
        self.ports.get(service)?.get(port).copied()
    }
    /// Whether `key` is a published port.
    fn publishes(&self, key: &SettingKey) -> bool {
        match key {
            SettingKey::Port { service, port } => self.binding(service, port).is_some(),
            SettingKey::Network(_) | SettingKey::Aliases { .. } => false,
        }
    }
    /// The networks of the Store the services of a Release join.
    pub fn networks(&self, declared: &DeclaredSettings) -> Networks {
        let mut joined = self.attached.clone();
        for (service, networks) in &declared.networks {
            for (network, names) in networks {
                let Some(Connection::Network(target)) = self.connections.get(network) else {
                    continue;
                };
                let own = self.aliases.get(service).and_then(|own| own.get(network));
                joined
                    .entry(service.clone())
                    .or_default()
                    .entry(target.clone())
                    .or_default()
                    .extend(own.unwrap_or(names).iter().cloned());
            }
        }
        joined
    }
    /// The names a Plan of the Release with these settings brings.
    pub fn membership(&self, definition: &ProjectDefinition) -> Membership {
        Membership {
            services: definition.sections().services().keys().cloned().collect(),
            networks: self.networks(&DeclaredSettings::of(definition)),
        }
    }
    /// Every value that is decided: published ports, networks with an answer
    /// and names that replace the Project's.
    pub fn values(&self) -> SettingsChange {
        let ports = self.ports.iter().flat_map(|(service, ports)| {
            ports.iter().map(|(port, host)| Setting::Port {
                service: service.clone(),
                port: port.clone(),
                host: Some(*host),
            })
        });
        let connections = self.connections.iter();
        let connections = connections.map(|(network, connection)| Setting::Network {
            network: network.clone(),
            connection: connection.clone(),
        });
        let aliases = self.aliases.iter().flat_map(|(service, networks)| {
            networks.iter().map(|(network, names)| Setting::Aliases {
                service: service.clone(),
                network: network.clone(),
                names: Some(names.clone()),
            })
        });
        ports.chain(connections).chain(aliases).collect()
    }
    /// These settings with `change`, for the Release of `definition`: how
    /// every Revision gets its settings. What the Release no longer declares
    /// goes; a published port only once another one takes its place or it is
    /// closed on purpose, so that a renamed port never closes silently. A
    /// network without an answer is refused.
    pub fn with(
        &self,
        change: &SettingsChange,
        definition: &ProjectDefinition,
    ) -> Result<Self, RuleError> {
        let declared = DeclaredSettings::of(definition);
        let mut next = self.carried(&declared);
        let services = definition.sections().services();
        next.attached.retain(|name, _| services.contains_key(name));
        for setting in change.iter() {
            next.set(setting, &declared)?;
        }
        next.settle_ports(self, &declared)?;
        next.check(&declared)?;
        Ok(next)
    }
    /// Without the answers about networks `declared` does not have.
    fn carried(&self, declared: &DeclaredSettings) -> Self {
        let mut next = self.clone();
        let names = declared.network_names();
        next.connections
            .retain(|network, _| names.contains(network));
        for (service, networks) in &mut next.aliases {
            let of_service = declared.networks.get(service);
            networks.retain(|name, _| of_service.is_some_and(|all| all.contains_key(name)));
        }
        next.aliases.retain(|_, networks| !networks.is_empty());
        if !names.is_empty() {
            next.answer_attached(&names);
        }
        next
    }
    /// The first Release with declared networks: one that is called what the
    /// joined network is called is that network.
    fn answer_attached(&mut self, names: &BTreeSet<&LogicalName>) {
        let attached = std::mem::take(&mut self.attached);
        for joined in attached.values().flat_map(BTreeMap::keys) {
            let same = names.iter().find(|name| name.as_str() == joined.as_str());
            if let Some(name) = same {
                let answer = Connection::Network(joined.clone());
                self.connections.entry((*name).clone()).or_insert(answer);
            }
        }
    }
    fn set(&mut self, setting: &Setting, declared: &DeclaredSettings) -> Result<(), RuleError> {
        let key = setting.key();
        if !declared.declares(&key) {
            // Closing a port the Release dropped is how it goes.
            if !(self.publishes(&key) && setting.is_off()) {
                return Err(declared.lacks(key));
            }
        }
        match setting.clone() {
            Setting::Port {
                service,
                port,
                host,
            } => put(&mut self.ports, service, port, host),
            Setting::Aliases {
                service,
                network,
                names,
            } => put(&mut self.aliases, service, network, names),
            Setting::Network {
                network,
                connection,
            } => {
                self.connections.insert(network, connection);
            }
        }
        Ok(())
    }
    /// A published port the Release does not declare goes when a declared one
    /// takes its place: one on the same address, or one that was closed
    /// `before` and is published now, for each that goes.
    fn settle_ports(
        &mut self,
        before: &Self,
        declared: &DeclaredSettings,
    ) -> Result<(), RuleError> {
        let mut dropped = Vec::new();
        for (service, ports) in &self.ports {
            for (port, host) in ports {
                let key = SettingKey::Port {
                    service: service.clone(),
                    port: port.clone(),
                };
                if !declared.declares(&key) {
                    dropped.push((service.clone(), port.clone(), *host, key));
                }
            }
        }
        for (service, port, ..) in &dropped {
            put(&mut self.ports, service.clone(), port.clone(), None);
        }
        let published: Vec<HostBinding> = self.bindings().map(|(.., host)| host).collect();
        dropped.retain(|(.., host, _)| !published.contains(host));
        let opened = self
            .bindings()
            .filter(|(service, port, _)| before.binding(service, port).is_none())
            .filter(|(.., host)| before.bindings().all(|(.., old)| old != *host))
            .count();
        match dropped.get(opened) {
            None => Ok(()),
            Some((service, port, host, key)) => Err(RuleError::PortDropped {
                service: service.clone(),
                port: port.clone(),
                host: *host,
                declared: declared.names_like(key),
            }),
        }
    }
    fn bindings(&self) -> impl Iterator<Item = (&LogicalName, &LogicalName, HostBinding)> {
        self.ports.iter().flat_map(|(service, ports)| {
            ports.iter().map(move |(port, host)| (service, port, *host))
        })
    }
    /// The networks `declared` has and nobody said anything about.
    pub fn undecided(&self, declared: &DeclaredSettings) -> Vec<LogicalName> {
        let names = declared.network_names().into_iter();
        names
            .filter(|name| !self.connections.contains_key(*name))
            .cloned()
            .collect()
    }
    /// The settings fit a Release: only what it declares, an answer for each
    /// of its networks, and no two ports on one binding. The names on the
    /// networks of the Store are checked with the neighbours
    /// ([`crate::attachment::check_names`]).
    pub fn check(&self, declared: &DeclaredSettings) -> Result<(), RuleError> {
        let values = self.values();
        if let Some(key) = values
            .iter()
            .map(Setting::key)
            .find(|key| !declared.declares(key))
        {
            return Err(declared.lacks(key));
        }
        let undecided = self.undecided(declared);
        if !undecided.is_empty() {
            return Err(RuleError::NetworkUndecided(undecided));
        }
        let mut used: Vec<HostBinding> = Vec::new();
        for (.., host) in self.bindings() {
            if used.iter().any(|other| other.conflicts_with(&host)) {
                return Err(RuleError::PortTwice(host));
            }
            used.push(host);
        }
        Ok(())
    }
    /// The values that differ in `after`.
    pub fn differences(&self, after: &Self) -> Vec<SettingDifference> {
        let (old, new) = (self.answers(), after.answers());
        let keys: BTreeSet<SettingKey> = old.iter().chain(new.iter()).map(Setting::key).collect();
        keys.into_iter()
            .filter_map(|key| {
                let (before, after) = (old.get(&key).cloned(), new.get(&key).cloned());
                (before != after).then_some(SettingDifference { key, before, after })
            })
            .collect()
    }
    /// The decided values as a person reads them: the networks an older
    /// Revision joined by hand are answers, too.
    pub fn answers(&self) -> SettingsChange {
        let mut all = self.values();
        for joined in self.attached.values().flat_map(BTreeMap::keys) {
            if let Ok(network) = LogicalName::new(joined.as_str()) {
                all.extend([Setting::Network {
                    network,
                    connection: Connection::Network(joined.clone()),
                }]);
            }
        }
        all
    }
}

/// Set or remove one entry; a service without any goes.
fn put<T>(
    all: &mut BTreeMap<LogicalName, BTreeMap<LogicalName, T>>,
    service: LogicalName,
    name: LogicalName,
    value: Option<T>,
) {
    match value {
        Some(value) => {
            all.entry(service).or_default().insert(name, value);
        }
        None => {
            if let Some(of_service) = all.get_mut(&service) {
                of_service.remove(&name);
                if of_service.is_empty() {
                    all.remove(&service);
                }
            }
        }
    }
}

#[cfg(test)]
mod rule_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindings_read_a_port_an_ipv4_or_an_ipv6_address() {
        let local: HostBinding = "8080".parse().unwrap();
        assert_eq!(local.to_string(), "127.0.0.1:8080");
        assert_eq!("0.0.0.0:80".parse::<HostBinding>().unwrap().port(), 80);
        assert_eq!(
            "[::1]:8443".parse::<HostBinding>().unwrap().to_string(),
            "[::1]:8443"
        );
        for invalid in [
            "0",
            "localhost:80",
            "1.2.3.4:0",
            "::1:80",
            "[::1]80",
            "1.2.3:80",
        ] {
            assert!(invalid.parse::<HostBinding>().is_err(), "{invalid}");
        }
    }

    #[test]
    fn bindings_conflict_on_one_port_of_one_address_or_of_all() {
        let binding = |text: &str| text.parse::<HostBinding>().unwrap();
        for (one, other, conflict) in [
            ("8080", "127.0.0.1:8080", true),
            ("8080", "8081", false),
            ("127.0.0.1:8080", "10.0.0.5:8080", false),
            ("0.0.0.0:8080", "127.0.0.1:8080", true),
            ("0.0.0.0:8080", "127.0.0.1:8081", false),
            ("[::]:8080", "127.0.0.1:8080", true),
            ("[::]:8080", "0.0.0.0:8080", true),
            ("[::]:8080", "[::1]:8080", true),
            ("0.0.0.0:8080", "[::1]:8080", false),
            ("[::ffff:127.0.0.1]:8080", "127.0.0.1:8080", true),
        ] {
            let (one, other) = (binding(one), binding(other));
            assert_eq!(one.conflicts_with(&other), conflict, "{one} and {other}");
            assert_eq!(other.conflicts_with(&one), conflict, "{other} and {one}");
        }
        assert!(binding("8080").is_local() && !binding("0.0.0.0:8080").is_local());
    }
}
