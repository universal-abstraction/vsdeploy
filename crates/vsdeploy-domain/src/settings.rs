//! Settings of one Installation that are not files of the application: the
//! host side of the ports its services declare, and the networks of the Store
//! its services join (docs/domain.md, Revision). They are part of a Revision.
use crate::{
    attachment::{self, Membership},
    manifest::ProjectDefinition,
    rule::RuleError,
    value::{LogicalName, NetworkName, ValueError},
};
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

/// The published ports of an Installation and the networks it joins.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InstallationSettings {
    ports: Ports,
    /// Settings stored by 0.8.0 have none.
    #[serde(default)]
    networks: Networks,
}
impl InstallationSettings {
    pub fn new(ports: Ports, networks: Networks) -> Self {
        Self { ports, networks }
    }
    pub fn networks(&self) -> &Networks {
        &self.networks
    }
    /// The names of the networks any service joins.
    pub fn network_names(&self) -> BTreeSet<&NetworkName> {
        self.networks.values().flat_map(BTreeMap::keys).collect()
    }
    /// The services that expect a network (`expects_network`) and join none.
    pub fn unattached(&self, definition: &ProjectDefinition) -> Vec<LogicalName> {
        let attached = |name| {
            self.networks
                .get(name)
                .is_some_and(|joined| !joined.is_empty())
        };
        let services = definition.sections().services().iter();
        services
            .filter(|(name, service)| service.expects_network() && !attached(*name))
            .map(|(name, _)| name.clone())
            .collect()
    }
    /// The names a Plan of `services` with these settings brings.
    pub fn membership(&self, services: BTreeSet<LogicalName>) -> Membership {
        Membership {
            services,
            networks: self.networks.clone(),
        }
    }
    pub fn ports(&self) -> &BTreeMap<LogicalName, BTreeMap<LogicalName, HostBinding>> {
        &self.ports
    }
    /// The binding of one declared port, if it is published.
    pub fn binding(&self, service: &LogicalName, port: &LogicalName) -> Option<HostBinding> {
        self.ports.get(service)?.get(port).copied()
    }
    /// Every binding names a port its service declares, and no two of them
    /// conflict; only services of the Release join networks, and their names
    /// there are unambiguous among themselves.
    pub fn check(&self, definition: &ProjectDefinition) -> Result<(), RuleError> {
        let services = definition.sections().services();
        let mut used: Vec<HostBinding> = Vec::new();
        for (service, ports) in &self.ports {
            for (port, binding) in ports {
                let declared = services
                    .get(service)
                    .is_some_and(|s| s.ports().contains_key(port));
                if !declared {
                    return Err(RuleError::PortNotDeclared {
                        service: service.clone(),
                        port: port.clone(),
                    });
                }
                if used.iter().any(|other| other.conflicts_with(binding)) {
                    return Err(RuleError::PortTaken {
                        binding: *binding,
                        by: None,
                    });
                }
                used.push(*binding);
            }
        }
        if let Some(unknown) = self.networks.keys().find(|s| !services.contains_key(*s)) {
            return Err(RuleError::NetworkServiceNotDeclared(unknown.clone()));
        }
        attachment::check_names(&self.membership(services.keys().cloned().collect()), &[])
    }
}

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

    #[test]
    fn settings_bind_only_declared_ports_and_each_binding_once() {
        let text = crate::testing::MANIFEST.replace(
            "depends_on = [\"db\"]\n",
            "depends_on = [\"db\"]\nports = { http = 8080, admin = 9090 }\n",
        );
        let definition = crate::manifest::ProjectManifest::parse(text.as_bytes())
            .unwrap()
            .into_definition()
            .unwrap();
        let name = |text: &str| LogicalName::new(text).unwrap();
        let settings = |entries: &[(&str, &str, &str)]| {
            let mut ports: BTreeMap<LogicalName, BTreeMap<LogicalName, HostBinding>> =
                BTreeMap::new();
            for (service, port, binding) in entries {
                ports
                    .entry(name(service))
                    .or_default()
                    .insert(name(port), binding.parse().unwrap());
            }
            InstallationSettings::new(ports, Networks::new())
        };
        let good = settings(&[("app", "http", "8080"), ("app", "admin", "0.0.0.0:9090")]);
        good.check(&definition).unwrap();
        assert_eq!(
            good.binding(&name("app"), &name("http")).unwrap().port(),
            8080
        );
        assert!(matches!(
            settings(&[("db", "http", "8080")]).check(&definition),
            Err(RuleError::PortNotDeclared { .. })
        ));
        assert!(matches!(
            settings(&[("app", "http", "8080"), ("app", "admin", "127.0.0.1:8080")])
                .check(&definition),
            Err(RuleError::PortTaken { by: None, .. })
        ));
        assert!(matches!(
            settings(&[("app", "http", "8080"), ("app", "admin", "0.0.0.0:8080")])
                .check(&definition),
            Err(RuleError::PortTaken { by: None, .. })
        ));
    }

    #[test]
    fn only_services_of_the_release_join_networks_under_clear_names() {
        let definition = crate::testing::definition();
        let name = |text: &str| LogicalName::new(text).unwrap();
        let joined = |service: &str, aliases: &[&str]| {
            let aliases = aliases.iter().map(|alias| name(alias)).collect();
            let edge = [(NetworkName::new("edge").unwrap(), aliases)].into();
            InstallationSettings::new(Ports::new(), [(name(service), edge)].into())
        };
        joined("app", &["shop", "app"]).check(&definition).unwrap();
        joined("app", &[]).check(&definition).unwrap();
        assert_eq!(
            joined("web", &["shop"]).check(&definition),
            Err(RuleError::NetworkServiceNotDeclared(name("web")))
        );
        assert!(matches!(
            joined("app", &["db"]).check(&definition),
            Err(RuleError::NameAmbiguous(_))
        ));
    }

    /// 0.8.0 stored settings without networks.
    #[test]
    fn settings_without_networks_still_read() {
        let old: InstallationSettings = serde_json::from_str("{\"ports\":{}}").unwrap();
        assert_eq!(old, InstallationSettings::default());
    }
}
